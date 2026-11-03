---
title: Timer requirements
description: What the timer must do before clock trees can be built, refined and checked, and the decisions of the timer stage C0.
---

## Decision

Every CTS gate is a timing number in propagated mode, so the timer meets the requirements below before CTS is built. None of them is met yet. Today the [timing engine](/design/timing/timing-engine/) times ideal clocks only: a register clock pin has the arrival edge time plus source latency plus network latency, clock slew 0, and the cells between the clock source and the register carry no delay. `set_clock_latency` and `set_clock_uncertainty` are supported; generated clocks and clock groups are resolved; the clock network is traced through buffers, inverters and integrated clock gates; the enable of an integrated clock gate is a checked endpoint. There is one scenario and no derates.

The requirements are useful without CTS: they time a design whose clock tree another tool built. Stage C0 also holds `cts.schedule`, so pre-CTS optimisation sees useful-skew targets before any tree exists.

```mermaid
flowchart TD
  t4["T4 Latency annotation table"] --> t1["T1 Propagated arrival: clock pre-pass"]
  t5["T5 Per-net wire source"] --> t1
  t7["T7 Incremental clock edits"] --> t1
  t1 --> t2["T2 Clock slew"]
  t1 --> t3["T3 Latency rules"]
  t1 --> t9["T9 Gate enable timing"]
  t1 --> t10["T10 Latency and skew queries"]
  t1 --> t15["T15 Register-pair query"]
  t15 --> sch["cts.schedule"]
  sch -->|"Offset annotations"| t4
  t6["T6 Clock design-rule checks"]
  t1 --> t11["T11 CPPR"]
  t12["T12 Several scenarios"] --> t11
```

## Requirements

| ID | The timer must | Current state |
|---|---|---|
| T1 | Time the clock network from each clock source: delay through clock buffers, inverters, gates and clock wires, per clock pin, per edge, early and late, in a clock pre-pass before the data pass (C0-D1). Each clock is `ideal` or `propagated`; `set_propagated_clock` on clocks, ports and pins is supported [@sdc22, p. 23]; the knob `timing.clocks` (`sdc`, `propagated` or `ideal`; default `sdc`) forces the mode (C0-D2) | Ideal clocks only; `set_propagated_clock` is skipped with a warning |
| T2 | Propagate slew to clock pins and use it in clock-to-output arcs and in setup and hold tables; support `set_clock_transition` for ideal clocks (C0-D4) | Clock slew 0 everywhere; `set_clock_transition` is skipped with a warning |
| T3 | Replace the network latency of a propagated clock by the propagated delay and keep its source latency [@bc09, section 7.2, p. 189]; take the propagated delay of the master to the generated clock's source pin as the segment that a generated clock's source latency models [@bc09, section 7.3, p. 200] (C0-D3) | Latency from constraints only |
| T4 | Keep a latency annotation table with two kinds, `Absolute` and `Offset`, per `ClockSinkKey`, clock, edge and early or late, that commands set without rewriting the constraints (C0-D5) | Only SDC `set_clock_latency` on pins |
| T5 | Take the RC tree of each net from a per-net wire source (`NetWireSource`): Steiner trees on clock nets as on data nets, then the stored embedding of a net listed in `ctree`, then a global route (C0-D6) | `timing.wire = steiner` builds its own tree per net; the driver of a clock net has no tree and the SPEF writer emits no clock nets |
| T6 | Report design-rule checks (transition, capacitance, fan-out) over all nets or clock nets only, with the clock-path limits of SDC `set_max_transition -clock_path`; `set_max_transition` and `set_max_capacitance` are supported | Limits are in the compiled library; no check is reported; the SDC commands are ignored with a note |
| T7 | Patch the clock network on an edit inside it (a buffer or inverter added or removed, a resize, a move) and update arrivals forward from the edit; a rebuild stays the fallback with its counter (C0-D7) | Any change of the clock network rebuilds the timer; nets of the ideal clock network are skipped by the local update |
| T8 | Gating checks on plain AND and OR gates in the clock network are not required: integrated clock gates are required, and `set_clock_gating_check` stays an error (C0-D8) | `set_clock_gating_check` is an error; a clock through a plain gate input starts as data |
| T9 | Check the enable of a gate against the propagated arrival and slew at the gate's clock pin | Uses the ideal arrival; follows from T1 |
| T10 | Answer `timing.clock_latency` and `timing.clock_skew`: per sink latency (source and network parts, early, late, rise, fall, and the annotation target), global skew per clock or group (largest minus smallest latency), local skew over timed launch and capture pairs, worst pairs, and per forest depth (C0-D10) | None |
| T11 | Remove common path pessimism on shared clock paths by the lowest common ancestor on the clock forest [@uitimer14; @tau15] (C0-D9) | None |
| T12 | Time several scenarios, so CTS can build in one and refine on the worst over all | One scenario |
| T13 | Evaluate the slack change at the endpoints of a sink for a latency change at its clock pin without committing; the move kind `Move::Latency { sink, clock, delta }` is reserved in the cone evaluator | Cone evaluation exists for cell moves only |
| T14 | Give switched capacitance per clock net (pin plus wire); internal power of clock cells needs library power models | No power models |
| T15 | List per selected endpoint, launch tag and edge the K worst paths with distinct start registers, for setup and for hold, with the slack at the current latencies (C0-D11) | `critical_paths` gives the worst path per tag and edge; two paths of one endpoint may start at the same register |

**The per-net wire source.** `NetWireSource` is a trait of the timer; `steiner`, the stored topology of `ctree` and the routing estimate's `groute` are its implementations. It meets these requirements:

1. **Content.** A source returns the wire only: a tree of nodes and segments with R and C per segment (and the layer, for reports), plus a map from each pin of the net to its node. The timer adds the pin capacitances (rise and fall, early and late) at those nodes.
2. **Change notification.** The owner of a source pushes the nets whose wire changed, and the timer drops their cached RC trees. The timer's own dirty rule (pins moved) stays.
3. **Precedence per net.** A net in `ctree` takes the stored topology until a stored global route that includes clock nets covers it; a routing estimate never overrides `ctree`; every other net covered by the active `groute` source takes it; the rest take `steiner`. Counts per source are reported in a note.
4. **Determinism.** A net's tree depends only on the source's state and the design, never on query order or thread count.
5. **SPEF.** `timing.write_spef` writes every net, clock nets included, from the active source, so OpenSTA times the same RC as our timer.

See [serving timing](/design/routing/estimate/#serving-timing-the-groute-wire-source) on the routing estimate page.

C0 holds T1 to T7, T9, T10 and T15, the clock forest index of T11, and `cts.schedule`. T8 is settled by the requirement above. T11 itself follows derates, T12 follows multi-scenario timing, T13 comes with useful-skew moves and T14 with power models. Driver slew parity with OpenSTA is a prerequisite of the 1 ps latency gate (see [Verification](/design/cts/verification/)).

## Decisions of the timer stage

Each decision has its evidence and its revisit condition. The memory figures are targets from sizes, not measurements (D13).

### C0-D1 Clock arrivals in a pre-pass

**Decision.** Propagated clock arrivals are computed in a clock pre-pass before the data pass, with the same chunked per-level kernel and barrier as the data passes [@hit82]. The members of the clock network get levels of their own: the depth in the clock trace, generated clocks after their masters, with the clock-to-output arc of a register that is the source of a generated clock inside the pre-pass. The results (early and late, rise and fall, arrival and slew) sit in a dense array, one entry per `ClockNet::reach` entry. The data pass starts the paths of each register from its clock pin entry instead of the ideal arrival; the register output stays at level 0.

**Evidence.** The clock-to-output arc of a register and the data-to-output arc of a latch are cut and do not count for levels, so the data levels do not order a clock pin before the register output, and the clock network cannot simply join the data levels (see [Timing graph](/design/timing/timing-graph/)). Counting the launch arcs instead would add the clock depth (10 to 20 on large trees) to the level count, move every data level and tag ID, need another rule for the latch loops that the cut breaks, and change the spare-slot layout of topology edits. Clock arrivals as tags in the data slots would mix clock identity into launch tags and grow the slot counts. `reach` is sorted per `(vertex, clock, rf)`, so the array index exists. At 64 B per entry the array is about 0.1 GB for a design of 1.36 million flops and about 0.35 GB for 4.9 million flops, per scenario. The pre-pass uses the timer's per-level rule, so its values are the same at any thread count.

**What would change it.** Experiment X3 shows the pre-pass costing more than 10 % of a full update on the 2 million sink design and counted launch arcs measure cheaper.

### C0-D2 Mode per clock

**Decision.** Each clock is `ideal` or `propagated`. `set_propagated_clock` on a clock makes it propagated; on a port or pin it makes the clocks through that pin propagated downstream of it. The SDC reference gives only the command and its object list [@sdc22, p. 23], so the pin rule is the timer's reading. `timing.clocks = sdc | propagated | ideal` (default `sdc`) overrides the constraints. The pin rule is checked against OpenSTA on a harness case before it is fixed.

**Evidence.** A global switch alone cannot read real constraint files, which set the mode per clock.

**What would change it.** The harness case shows another pin rule; a published source wins over the reference timer if they differ, and the page records the difference.

### C0-D3 Latency rules

**Decision.** For a propagated clock the propagated delay replaces the SDC network latency and the source latency is kept [@bc09, section 7.2, p. 189]. The latency at a register of a generated clock is the master's source latency, the generated clock's source latency and its network latency [@bc09, section 7.3, p. 200]; the generated clock's source latency models the segment from the master's definition to the generated clock's definition, so with a propagated master the propagated delay of that segment takes its place. That reading is ours and is checked on the harness. An SDC network latency on a propagated clock or pin, and an SDC source latency on a generated clock whose master is propagated, are ignored with a note of their own codes, so no segment is counted twice.

**Evidence.** Adding the SDC network latency on top of the propagated delay counts the network twice, against [@bc09].

**What would change it.** OpenSTA differs on the harness and the source is silent on the case.

### C0-D4 Clock slew

**Decision.** The propagated slew at a clock pin feeds the clock-to-output arcs and the setup and hold tables. Ideal clocks take `set_clock_transition`, else 0. A slew-0 query at an ideal clock pin is counted under a note code of its own, not `TIM0303`.

**Evidence.** On a generated netlist of 300 flops all 1200 `TIM0303` counts come from ideal clock pins, so the note says nothing about real out-of-range loads. A library default ideal slew has no source in SDC.

**What would change it.** The ideal clock slew default of OpenSTA at the pinned commit is not 0.

### C0-D5 Latency annotation kinds

**Decision.** The latency annotation table (`LatencyAnnotations`, a checkpointed extension in the step hash) has two kinds per key `(ClockSinkKey, clock, rf, el)`, and each entry records its writer (`estimate`, `schedule`, `user`):

- `Absolute` is the zero-offset latency: what the sink sees on a tree with no useful skew. `cts.annotate`, macro clock pins and block clock ports write it. When `cts.annotate` stores the estimate of a tree built to offsets, it stores the estimate minus the sink's `Offset`, so a target miss folds into `Absolute` and the offset is never counted twice.
- `Offset` is the useful-skew target that `cts.schedule` writes.

In ideal mode the latency of a sink is (`Absolute`, else the SDC pin latency, else the SDC clock network latency) plus `Offset`, plus the source latency. In propagated mode it is the propagated value; the `Offset` is then read only by `cts.build` and `cts.refine` as a target and by `timing.clock_latency` as "target and actual". A change of an entry is a local update: the launch cone of the sink and its capture checks.

**Evidence.** With one absolute value per key, `cts.annotate` and `cts.schedule` overwrite each other. Writing SDC `set_clock_latency` is a constraint change, which rebuilds the timer (see [Incremental timing](/design/timing/incremental-timing/)). Scheduling before the build and offsets as the builder input are the published order [@held03; @tsao02; @ewetz17].

**What would change it.** Schedule targets are wanted as absolute latencies.

### C0-D6 Per-net wire source

**Decision.** The timer takes the wire of each net from a per-net wire source, the trait `NetWireSource`. Its first implementation is today's `steiner`, now also on clock nets, and the SPEF writer emits clock nets. `stored_topology` (the embedding of a net listed in `ctree`) and `groute` (a global route) are further implementations of the same trait; neither blocks C0.

**Evidence.** The C0 gate times trees built by OpenROAD, which have no stored embedding. OpenROAD's placement parasitics build their own trees per net too (see [Timing correlation references](/design/timing/timing-correlation/)), so Steiner trees on clock nets compare like with like. Decision D6 (built trees are timed on their planned topology) is the `stored_topology` source.

**What would change it.** Clock latency or skew on Steiner wires falls outside the wire-model limits against OpenROAD's extraction on the same tree.

### C0-D7 Incremental clock edits

**Decision.** The clock network keeps per-vertex ranges into `pins` and `reach` with an append area, as the tag slots do, and an edit retraces locally. The dirty scope per edit:

- a buffer or inverter inserted or removed: the clock is retraced below the edit (an inverter flips the polarity there); the driver and all sinks of the split or joined net are dirty;
- a resize: the input capacitance changes, so the parent net's load, its driver's delay and slew and the arrivals of all siblings on that net are dirty, and so is the cell's own output net;
- a move: the wires of the parent net and of the cell's output net change; the parent driver, its sinks and the output net's sinks are dirty.

From the dirty set the clock pre-pass runs forward over the affected subtrees only, then the data cones of the affected sinks update. A rebuild stays the fallback with its counter (`rebuilds_clock_network`). The constraint-resolution share of the linear cost of topology edits stays with the incremental timing work.

**Evidence.** Refinement, hold repair and concurrent clock and data optimisation make many small clock edits. At 5 million `reach` entries a memmove of the sorted vectors per edit takes milliseconds, against the 100 us resize target. Today a topology edit is linear in the graph (62 ms for a buffer insertion on `synth-1m`: the constraints, the clock trace and the endpoints are found again; see [Timing speed](/design/timing/timing-speed/)), and an edit inside the clock network rebuilds the timer. The incremental contest form is [@tau15].

**What would change it.** Experiment X4 shows patching the sorted vectors under the targets on the 2 million sink design.

### C0-D8 Clock gates, muxes and plain gates

**Decision.** D15: the clock network follows a clock through the combinational arcs of cells that are not cut (the data arc of a latch is cut): buffers, inverters, the clock to gated clock arc of an integrated clock gate, and plain gates and muxes where the gate leads to a clock pin. A clock stops being a clock at a data pin, an asynchronous pin, a pin with a check, an output port and the input of a gate that leads to no clock pin (`TIM0274`), so a clock used as data stays data and the other inputs of such a gate keep their paths. The other inputs of a plain cell that the clock passes are gating pins: the gated clock carries no data, so the paths to them end there, and their inferred clock gating checks (setup and hold of the enable against the clock at the cell, by the AND or OR function of the cell) are not done; the pins are listed by `TIM0514` and never count as passing. `set_clock_gating_check` stays an error. An integrated clock gate is checked by its own library arcs; its enable check reads the propagated arrival and slew at the gate's clock pin. In `cts.schedule` the enable is a capture node whose latency is the gate's clock-pin latency, bounded above by its sinks' latency minus a gate delay estimate; that bound is our engineering. A mux passes every clock at its inputs, and `reach` holds several clocks per member.

**Evidence.** A clock propagates through the combinational cells of the clock network up to the clock pins, and a gating signal at a gate on that path is checked as a clock gating check, inferred for AND-type and OR-type cells [@bc09]. OpenSTA checks the inferred gating checks by default (`sta_gated_clock_checks_enabled`, default 1) and propagates the enable path through the gating cell (`sta_propagate_gated_clock_enable`, default 1) [@opensta-variables]; we do neither. Synthesis of a behavioural clock gate gives a latch plus an and2 (the frontend's stand-in); a clock stopped at the gate leaves every register behind it without a clock. On the corpus netlists (sky130 HD, clock periods 10000 ns, io delays 0; see [Timing correlation](/design/timing/timing-correlation/)) a clock stopped at the gate times 38 endpoints of `ibex.minimal` and 42 of `cv32e40p`; following the clock through the gates times 2,536 and 2,689 (OpenSTA 2,537 and 2,689), and the critical path in the correlate mode is that of OpenSTA, 2.0806 ns against 2.0806 ns and 7.9052 ns against 7.9052 ns. On `pulp_c910` the timed endpoints go from 12,978 to 119,619 (OpenSTA 202,080) and the critical path is OpenSTA's, 2.0648 ns. The peak memory of the timing step does not grow beyond 1 % (`ibex.minimal` 152 to 153 MiB, `pulp_c910` 7,073 to 7,143 MiB, `cva6` 2,127 to 1,699 MiB, its before value from an earlier recorded run). The clock network grows by the gated part of the tree only.

**What would change it.** The inferred gating checks are built (then the gating pins are endpoints and `TIM0514` covers only cells without an AND or OR function), or a design needs a clock stopped at a plain gate (then a `set_clock_sense -stop_propagation` style constraint, not a default).

### C0-D9 Variation, scenarios and CPPR

**Decision.** No derates and one scenario; every clock array is indexed by scenario like `Values`. The timer builds the clock forest index: per member and clock the parent and the depth, and the lowest common ancestor by Euler tour and sparse table. Per-level skew, `cts.adopt` and CPPR read it. CPPR itself is path-based credit on reported and evaluated paths by the lowest common ancestor [@uitimer14; @tau15], and comes after derates.

**Evidence.** The clock network is a forest per clock (one clock fan-in per member), so with one corner and equal early and late source latency the early and late arrivals of one transition are equal on a shared node and the same-transition credit is zero. A launch and a capture that pass a shared pin with opposite transitions (a rising-edge and a falling-edge register behind one buffer) see the rise and the fall arrival there, so the credit, and with it the CPPR setting of OpenSTA, decides their slack. Experiment X5 measures this before the C0 gate, and the gate fixes the OpenSTA setting it uses.

**What would change it.** X5 shows slack differences between the OpenSTA CPPR settings on the C0 designs; then path-based CPPR, at least for opposite-transition pairs, comes into C0.

### C0-D10 Latency and skew queries

**Decision.** `timing.clock_latency` gives per sink the source and network parts, early, late, rise and fall, and the annotation target. `timing.clock_skew` gives the global skew per clock or skew group (largest minus smallest latency, per analysis kind), the local skew per timed pair (capture minus launch latency, pairs from T15), the worst pairs and the skew per forest depth. Both work in ideal mode with annotations. Global skew is the largest minus the smallest clock latency [@bc09, section 2.6, p. 30]; local skew per pair (capture minus launch latency) is our convention.

**Evidence.** Every CTS gate and the refinement cost read these values.

**What would change it.** `report_clock_skew` of OpenSTA uses another definition on the harness; the page records the difference.

### C0-D11 Register-pair query

**Decision.** The pairs are, per selected endpoint, launch tag and edge, the K worst paths with distinct start registers, found by top-K distinct-start propagation: a forward pass over the union of the fan-in cones of the selected endpoints keeps at each vertex, per tag, analysis kind and edge, a list of at most K `(start register, arrival)` entries with distinct starts, merged from the fan-in arcs. Setup (late) and hold (early) run as separate passes. The pair slack is the timer's own endpoint check for the pair's tag, so it is the slack at the current latencies.

- K is a parameter of the query, distinct starts per endpoint; `cts.schedule` asks for 4. `timing.paths_per_endpoint` keeps its meaning (paths per tag and edge) for `critical_paths`.
- Endpoints are selected by their zero-offset setup or hold slack (the slack with the current `Offset` removed) below `cts.skew.pair_slack`, which is at least `hi - lo` of the widest offset bounds: offsets change a pair's slack by at most that much from zero offsets, so a pair above the bound cannot become critical.
- Ties at the K boundary break by the `ClockSinkKey` of the start, so the lists are the same at any thread count.
- Exact all pairs (K unbounded) is the oracle on small designs; per register only the worst incoming and outgoing slack, from existing slacks, serves a cheaper scheduler.

**Evidence.** The lists are exact for the top K distinct starts at every endpoint: a start that K other starts beat at a vertex is beaten by the same K at every endpoint reached through that vertex. Time is O(K x arcs of the cones), memory O(K x vertices of the cones), freed after the query. All pairs are quadratic in the worst case at 4.9 million flops, and `critical_paths` repeats starts. The register graph and sparse constraint graphs are published [@albrecht99; @held03; @ewetz15]; the K-list propagation is our engineering on the max-plus merge of the levelised pass [@hit82].

**What would change it.** Experiment X1 shows K = 4 losing more than 1 % of the exact schedule's worst slack on `ibex-small`.

### C0-D12 `cts.schedule` in C0

**Decision.** `cts.schedule` is part of C0; it is described under "Useful skew" on [Refinement and useful skew](/design/cts/refinement-and-useful-skew/). C4 builds and refines to its targets.

**Evidence.** The scheduler needs only ideal clocks, the pair query and the annotation table, all in C0; pre-CTS optimisation then sees the targets.

**What would change it.** The scheduler turns out to need a built tree.

### C0-D13 Flat timer and the sink key

**Decision.** The timer stays flat on a uniquified design. All clock data outside the timer's own arrays, the annotation table above all, is keyed by `ClockSinkKey` = (instance path from the top, pin name), interned and persisted in this form. The timer maps a key to its flat pin when it is built. A per-module timer with per-instance context maps the same key to (instance context, module pin), and a block's internal latency composes with an `Absolute` annotation at its clock port, as for macro clock pins.

**Evidence.** A flat `PinId` is renumbered by uniquify and compaction, and a module pin plus instance ID changes with uniquify; either would need a format change once the table is persisted. At 320 B per pin and scenario and about 3 pins per cell, 50 million cells need about 48 GB for the flat timer, which with the database does not fit a 61 GB host; 10 million cells need about 10 GB. The clock arrays add 0.1 to 0.35 GB, and the pair lists are bounded by the selected cones times K.

**What would change it.** Experiment X6 measures the bytes per pin in propagated mode above the budget on `mempool.minpool`; hierarchical timing then comes before the large CTS gates.

## Experiments of the timer stage

None has run. Each records its inputs (design, library, corner, knob values) and key numbers here when it runs.

| ID | Question | Setup | Metric | Decision it settles |
|---|---|---|---|---|
| X1 | Does K = 4 distinct starts per endpoint keep the schedule? | K = 1, 4, 16 against exact pairs on `ibex-small` | Worst slack and TNS after scheduling, run time | C0-D11, K |
| X2 | Does the LP scheduler beat minimum mean cycle? | `mean_cycle` against `lp` on `ibex-small` and one corpus design | Worst slack, TNS, run time | D10 |
| X3 | What does the clock pre-pass cost? | Pre-pass against the full update on the 2 million sink synthetic design; counted launch arcs if the pre-pass exceeds 10 % | Time share of a full update | C0-D1 |
| X4 | Do per-vertex ranges pay for clock edits? | Per-vertex ranges against patching the sorted vectors, on a refine-like edit trace on the 2 million sink design | Time per edit | C0-D7 |
| X5 | Does the CPPR setting of OpenSTA change slacks on the C0 designs? | OpenSTA with CPPR off, same pin and same transition, on the C0 designs with OpenROAD's tree | Setup and hold slack differences per endpoint | C0-D9, the setting of the gate |
| X6 | Does propagated mode fit the memory budget? | Full propagated update on `mempool.minpool` | Bytes per pin per scenario | C0-D13 |

**Risk.** Without derates and CPPR, propagated timing has no on-chip variation, so long latencies look free. Reports show latency next to skew, and the build gate limits latency against the baseline.
