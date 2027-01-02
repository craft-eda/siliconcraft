---
title: Timer requirements
description: What the timer must do before clock trees can be built, refined and checked, and the decisions of the timer stage C0.
---

## Decision

Every CTS gate is a timing number in propagated mode, so the timer meets the requirements below before CTS is built. The [timing engine](/design/timing/timing-engine/) times ideal and propagated clocks: a propagated clock is timed through its network in a clock pre-pass, with its slew at the clock pins, and `timing.clock_latency` and `timing.clock_skew` read the result. `set_clock_latency` and `set_clock_uncertainty` are supported; generated clocks and clock groups are resolved; the clock network is traced through buffers, inverters and integrated clock gates; the enable of an integrated clock gate is a checked endpoint. There is one scenario and no derates.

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
| T1 | Time the clock network from each clock source: delay through clock buffers, inverters, gates and clock wires, per clock pin, per edge, early and late, in a clock pre-pass before the data pass (C0-D1). Each clock is `ideal` or `propagated`; `set_propagated_clock` on clocks, ports and pins is supported [@sdc22, p. 23]; the knob `timing.clocks` (`sdc`, `propagated` or `ideal`; default `sdc`) forces the mode (C0-D2) | Done: the clock pre-pass, `set_propagated_clock` on clocks, ports and pins, and the knob |
| T2 | Propagate slew to clock pins and use it in clock-to-output arcs and in setup and hold tables; support `set_clock_transition` for ideal clocks (C0-D4) | The propagated slew feeds the clock-to-output arcs and the check tables; an ideal clock has the slew of its `set_clock_transition` at its register clock pins (per edge and per `-min` or `-max`), 0 without one; a propagated clock ignores the command |
| T3 | Replace the network latency of a propagated clock by the propagated delay and keep its source latency [@bc09, section 7.2, p. 189]; take the propagated delay of the master to the generated clock's source pin as the segment that a generated clock's source latency models [@bc09, section 7.3, p. 200] (C0-D3) | Done, with the notes `TIM0286` and `TIM0287` for the latencies the constraints give and the propagated delay replaces |
| T4 | Keep a latency annotation table per `ClockSinkKey`, clock, edge and early or late, that commands set without rewriting the constraints (C0-D5) | The table `LatencyAnnotations` (extension `latency_annotations`, kind `Absolute`, the writer of each entry) is in the checkpoint; the timer reads it at a pin after the propagated value and before the SDC latency of the pin; a change is a local update; entries with no pin or no clock are left out with `TIM0289` and `TIM0290`. No command writes it yet |
| T5 | Take the RC tree of each net from a per-net wire source (`NetWireSource`): Steiner trees on clock nets as on data nets, then the stored embedding of a net listed in `ctree`, then a global route (C0-D6) | `timing.wire = steiner` builds its own tree per net, on the nets of a propagated clock too, and the SPEF writer emits those; there is no per-net source trait and an ideal clock net has no tree |
| T6 | Report design-rule checks (transition, capacitance, fan-out) over all nets or clock nets only, with the clock-path limits of SDC `set_max_transition -clock_path`; `set_max_transition` and `set_max_capacitance` are supported | Limits are in the compiled library; no check is reported; the SDC commands are ignored with a note |
| T7 | Patch the clock network on an edit inside it (a buffer or inverter added or removed, a resize, a move) and update arrivals forward from the edit; a rebuild stays the fallback with its counter (C0-D7) | Any change of the clock network rebuilds the timer; nets of the ideal clock network are skipped by the local update, and an edit on a net of a propagated clock makes the values stale (`IncrStats::clock_updates`): a read of a value runs a full update, a read of the clock alone runs the clock pre-pass (`Timer::clock_pin_times_alone`) |
| T8 | Gating checks on plain AND and OR gates in the clock network are not required: integrated clock gates are required, and `set_clock_gating_check` is skipped with the warning `SDC0033` (C0-D8) | `set_clock_gating_check` is skipped with `SDC0033`; a clock through a plain gate input starts as data |
| T9 | Check the enable of a gate against the propagated arrival and slew at the gate's clock pin | Done: the check reads the arrival and slew at the gate's clock pin |
| T10 | Answer `timing.clock_latency` and `timing.clock_skew`: per sink latency (source and network parts, early, late, rise, fall, and the annotation target), global skew per clock or group (largest minus smallest latency), local skew over timed launch and capture pairs, worst pairs, and per forest depth (C0-D10) | Latency per sink (source and network parts, early, late, rise, fall) and per clock the global skew and the worst launch and capture pair; no annotation target, no local skew list and no skew per depth |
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
5. **SPEF.** `io.write_spef` writes every net, clock nets included, from the active source, so OpenSTA times the same RC as our timer.

See [serving timing](/design/routing/estimate/#serving-timing-the-groute-wire-source) on the routing estimate page.

C0 holds T1 to T7, T9, T10 and T15, the clock forest index of T11, and `cts.schedule`. T8 is settled by the requirement above. T11 itself follows derates, T12 follows multi-scenario timing, T13 comes with useful-skew moves and T14 with power models. Driver slew parity with OpenSTA is a prerequisite of the 1 ps latency gate (see [Verification](/design/cts/verification/)).

## Decisions of the timer stage

Each decision has its evidence and its revisit condition. The memory figures are targets from sizes, not measurements (D13).

### C0-D1 Clock arrivals in a pre-pass

**Decision.** Propagated clock arrivals are computed in a clock pre-pass before the data pass, with the same chunked per-level kernel and barrier as the data passes [@hit82] (`prop/clock.rs`). Its vertices are the members of the network of the propagated clocks and the pins where they start as data, in the order of their graph levels (the net arcs and the combinational arcs the trace follows count for the levels), in generations: generated clocks after their masters, with the clock-to-output arc of a register that is the source of a generated clock evaluated between the generations. The results (network latency and slew, early and late, rise and fall, and a flag) sit in dense arrays, one entry per `ClockNet::reach` and per `ClockNet::starts` entry, 65 bytes an entry; with all clocks ideal they are empty and nothing runs. The data pass starts the paths of each register from its clock pin entry instead of the ideal arrival; the register output stays at level 0.

**Evidence.** The clock-to-output arc of a register and the data-to-output arc of a latch are cut and do not count for levels, so the data levels do not order a clock pin before the register output, and the clock network cannot join the data levels (see [Timing graph](/design/timing/timing-graph/)). Counting the launch arcs instead would add the clock depth (10 to 20 on large trees) to the level count, move every data level and tag ID, need another rule for the latch loops that the cut breaks, and change the spare-slot layout of topology edits. Clock arrivals as tags in the data slots would mix clock identity into launch tags and grow the slot counts. `reach` is sorted per `(vertex, clock, rf)`, so the array index exists. At 64 B per entry the array is about 0.1 GB for a design of 1.36 million flops and about 0.35 GB for 4.9 million flops, per scenario. The pre-pass uses the timer's per-level rule, so its values are the same at any thread count.

**What would change it.** Experiment X3 shows the pre-pass costing more than 10 % of a full update on the 2 million sink design and counted launch arcs measure cheaper.

### C0-D2 Mode per clock

**Decision.** Each clock is `ideal` or `propagated`. `set_propagated_clock` on a clock makes it propagated; on a port or pin it makes the clocks through that pin propagated from that pin on, with their delay from the source, and the pins before it stay ideal. The SDC reference gives only the command and its object list [@sdc22, p. 23], so the pin rule is that of the reference timer on the harness case below. `timing.clocks = sdc | propagated | ideal` (default `sdc`) overrides the constraints.

**Evidence.** A global switch alone cannot read real constraint files, which set the mode per clock. Harness case: the corpus Ibex with the reference tree, `set_propagated_clock` on the output pin of its clock gate only, timed by OpenSTA on our SPEF: the hold WNS is that of the whole clock propagated (452.47 ps), and the setup and hold slacks behind the gate carry the delay from the clock port, about 385 ps more than counting from the pin. With the delay from the source the timer's endpoint slacks agree as in propagated mode. The reference timer also reports clock arrivals with the network delay for ideal clocks (its latency and skew reports do not depend on the mode); the timer's queries give the latency the checks use.

**What would change it.** The harness case shows another pin rule; a published source wins over the reference timer if they differ, and the page records the difference.

### C0-D3 Latency rules

**Decision.** For a propagated clock the propagated delay replaces the SDC network latency and the source latency is kept [@bc09, section 7.2, p. 189]. The latency at a register of a generated clock is the master's source latency, the generated clock's source latency and its network latency [@bc09, section 7.3, p. 200]; the generated clock's source latency models the segment from the master's definition to the generated clock's definition, so with a propagated master the propagated delay of that segment takes its place. That reading is ours and is checked on the harness. An SDC network latency on a propagated clock or pin, and an SDC source latency on a generated clock whose master is propagated, are ignored with a note of their own codes, so no segment is counted twice.

**Evidence.** Adding the SDC network latency on top of the propagated delay counts the network twice, against [@bc09].

The reference timer reads the two commands in order instead: a `set_clock_latency` after `set_propagated_clock` on the same clock or pin makes it ideal again, and `set_propagated_clock` removes a latency set before it. The timer ignores the network latency whatever the order, as the decision says.

**What would change it.** OpenSTA differs on the harness and the source is silent on the case.

### C0-D4 Clock slew

**Decision.** The propagated slew at a clock pin feeds the clock-to-output arcs and the setup and hold tables. Ideal clocks take `set_clock_transition`, else 0. The edge of the command is the edge at the clock pin, `-max` is the late side and `-min` the early side. Where several ideal clocks reach a pin the late side takes the largest and the early side the smallest. A pin that only propagated clocks reach keeps the propagated slew: the command applies to ideal clocks only [@sdc22].

**Evidence.** A library default ideal slew has no source in SDC. On the stage bench net 3 (`dfxtp_1`, `set_clock_transition` of 200 ps) the clock-to-output delay is 411.4 ps in the reference timer; the timer reads the flop at the 200 ps. A pin that an ideal and a propagated clock both reach is an ideal pin, as in the reference timer, so its slew is the transition.

**What would change it.** The ideal clock slew default of OpenSTA at the pinned commit is not 0.

### C0-D5 Latency annotations

**Decision.** The latency annotation table (`LatencyAnnotations`, a checkpointed extension in the step hash, defined in `sc-timing`) holds one entry per key `(ClockSinkKey, clock, rf, el)`. `ClockSinkKey` is the instance path from the top and the pin name, as text, so a key survives `design.uniquify`, compaction and every edit that keeps the names. Each entry records its writer (`estimate`, `schedule`, `user`) and has a kind. The one kind, `Absolute`, is the network latency at the pin in ps. The stored form has a kind column, so a second kind is a new value of it and no new layout.

The latency of a pin is, in this order:

1. the propagated value, where the clock is propagated at the pin;
2. the annotation of the pin for the clock, edge and kind;
3. the latency of the SDC command on the pin (the last matching command);
4. the latency of the SDC command on the clock;

plus the source latency of the clock. Ports and virtual clocks have no pin, so no annotation reaches them. Every reader of a network latency goes through `checks::network_latency`, so the data pass, the checks, the path walk, the latency and skew queries and the I/O delays with a reference pin agree.

`cts.annotate` is the writer `estimate`. It stores an entry for the clock pin of each clock gate, for each clock that reaches it, both edges, early and late: the latency of the constraints at that pin (read from the constraints with the annotations left out, so a second run never adds to the first) plus the arrival at the gate less the median arrival at the registers of the clock, both from a trial tree ([Trial trees](/design/cts/tree-building/#trial-trees)). Registers, ports and virtual clocks get no entry, so a latency the user set stays in force and only the difference to the registers moves. A run replaces every entry of its writer and leaves the others, and stores nothing at a key that another writer holds. `cts.build` does not read the table, and a design with a clock tree record is refused by `cts.annotate`, since the propagated value comes first.

The timer resolves the entries to vertices once, when it is built and when the table, the numbering of the vertices or what a name finds changes, and looks a pin up by binary search. The latency rows of the constraints are indexed by pin the same way (`cons/latency.rs`), so a lookup costs the rows of its pin and not every row of the design. An entry whose pin or clock is gone is left out and counted in a note. A change of an entry is a local update: it marks what a change of the propagated value at the pin marks (the pin, the ends of its cut arcs, the endpoints of its check arcs, the latches it opens, the I/O delays that count from it), with no rebuild.

**Evidence.** Writing SDC `set_clock_latency` is a constraint change, which rebuilds the timer (see [Incremental timing](/design/timing/incremental-timing/)). On sky130 cells (a clock gate whose enable comes from a flop) an annotation at the gate clock pin gives the slacks of `set_clock_latency` on that pin bit for bit, and both equal the reference timer to 0.01 ps for latencies of +0.4, -0.3 and 0 ns at the gate and +0.25 ns at the launching flop (`tests/it/latency_annotations.rs`). Scheduling before the build and offsets as the builder input are the published order [@held03; @tsao02; @ewetz17].

**What would change it.** A second kind of entry (a schedule target) is wanted, or the table is wanted per scenario.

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

**Decision.** D15: the clock network follows a clock through the combinational arcs of cells that are not cut (the data arc of a latch is cut): buffers, inverters, the clock to gated clock arc of an integrated clock gate, and plain gates and muxes where the gate leads to a clock pin. A clock stops being a clock at a data pin, an asynchronous pin, a pin with a check, an output port and the input of a gate that leads to no clock pin (`TIM0274`), so a clock used as data stays data and the other inputs of such a gate keep their paths. The other inputs of a plain cell that the clock passes are gating pins: the gated clock carries no data, so the paths to them end there, and their inferred clock gating checks (setup and hold of the enable against the clock at the cell, by the AND or OR function of the cell) are not done; the pins are listed by `TIM0514` and never count as passing. `set_clock_gating_check` is skipped with the warning `SDC0033`, since no check uses its margins. An integrated clock gate is checked by its own library arcs; its enable check reads the propagated arrival and slew at the gate's clock pin. In `cts.schedule` the enable is a capture node whose latency is the gate's clock-pin latency, bounded above by its sinks' latency minus a gate delay estimate; that bound is our engineering. A mux passes every clock at its inputs, and `reach` holds several clocks per member. The clock tree record ends its trees at the same gates ([Tree building](/design/cts/tree-building/)).

**Evidence.** A clock propagates through the combinational cells of the clock network up to the clock pins, and a gating signal at a gate on that path is checked as a clock gating check, inferred for AND-type and OR-type cells [@bc09]. OpenSTA checks the inferred gating checks by default (`sta_gated_clock_checks_enabled`, default 1) and propagates the enable path through the gating cell (`sta_propagate_gated_clock_enable`, default 1) [@opensta-variables]; we do neither. Synthesis of a behavioural clock gate gives a latch plus an and2 (the frontend's stand-in); a clock stopped at the gate leaves every register behind it without a clock. On the corpus netlists (sky130 HD, clock periods 10000 ns, io delays 0; see [Timing correlation](/design/timing/timing-correlation/)) a clock stopped at the gate times 38 endpoints of `ibex.minimal` and 42 of `cv32e40p`; following the clock through the gates times 2,536 and 2,689 (OpenSTA 2,537 and 2,689), and the critical path in the correlate mode is that of OpenSTA, 2.0806 ns against 2.0806 ns and 7.9052 ns against 7.9052 ns. On `pulp_c910` the timed endpoints go from 12,978 to 119,619 (OpenSTA 202,080) and the critical path is OpenSTA's, 2.0648 ns. The peak memory of the timing step does not grow beyond 1 % (`ibex.minimal` 152 to 153 MiB, `pulp_c910` 7,073 to 7,143 MiB, `cva6` 2,127 to 1,699 MiB, its before value from an earlier recorded run). The clock network grows by the gated part of the tree only.

**What would change it.** The inferred gating checks are built (then the gating pins are endpoints and `TIM0514` covers only cells without an AND or OR function), or a design needs a clock stopped at a plain gate (then a `set_clock_sense -stop_propagation` style constraint, not a default).

### C0-D9 Variation, scenarios and CPPR

**Decision.** No derates and one scenario; every clock array is indexed by scenario like `Values`. The timer builds the clock forest index: per member and clock the parent and the depth, and the lowest common ancestor by Euler tour and sparse table. Per-level skew, `cts.adopt` and CPPR read it. CPPR itself is path-based credit on reported and evaluated paths by the lowest common ancestor [@uitimer14; @tau15], and comes after derates.

**Evidence.** The clock network is a forest per clock (one clock fan-in per member), so with one corner and equal early and late source latency the early and late arrivals of one transition are equal on a shared node and the same-transition credit is zero. A launch and a capture that pass a shared pin with opposite transitions (a rising-edge and a falling-edge register behind one buffer) see the rise and the fall arrival there, so the credit, and with it the CPPR setting of OpenSTA, decides their slack. Experiment X5 measures this before the C0 gate, and the gate fixes the OpenSTA setting it uses.

**What would change it.** X5 shows slack differences between the OpenSTA CPPR settings on the C0 designs; then path-based CPPR, at least for opposite-transition pairs, comes into C0.

### C0-D10 Latency and skew queries

**Decision.** `timing.clock_latency` gives per sink the source and network parts, early, late, rise and fall, and the annotation target. `timing.clock_skew` gives the global skew per clock or skew group (largest minus smallest latency, per analysis kind), the local skew per timed pair (capture minus launch latency, pairs from T15), the worst pairs and the skew per forest depth. Both work in ideal mode with annotations. Global skew is the largest minus the smallest clock latency [@bc09, section 2.6, p. 30]; local skew per pair (capture minus launch latency) is our convention.

The worst pair of `timing.clock_skew` is the pair skew of the reference timer's clock skew report: for setup the late launch latency plus the setup uncertainty minus the early capture latency, for hold the early launch latency minus the hold uncertainty minus the late capture latency, over the register (and latch) clock pins and the clock pins of setup and hold checks that a data path joins, worst by magnitude; it is launch minus capture, the opposite sign of the local skew convention above. Global skew is taken over the register and latch clock pins only, as in the reference timer's latency report; the clock pins of clock gates are listed by `timing.clock_latency` as `gate`. The annotation target, the local skew list of T15 and the skew per forest depth are not built.

**Evidence.** Every CTS gate and the refinement cost read these values. On the corpus Ibex with the reference tree (see the table below) the global skew is 142.55 ps rise and 321.49 ps fall against 142.8 ps and 321.6 ps of the reference timer on our SPEF, with the same pins, and the worst pair is the same pair, 1200.22 ps against 1198.6 ps.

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

### Propagated clocks against the reference timer

Inputs: the corpus `ibex.minimal` (sky130 hd, typical corner, 1000 ns clock), placed, with the clock tree of the reference flow (`clock_tree_synthesis` with `clkbuf_4`, `clkbuf_8` and `clkbuf_16`, then legalised; 2,007 register and latch clock pins and one clock gate). Our side: `timing.clocks = propagated`, `timing.delay_calc = correlate`, `timing.wire = steiner`, the wire RC of the platform `setRC.tcl` (signal met1, clock met3), `timing.clock_latency`, `timing.clock_skew`, `timing.report` and `io.write_spef`. Reference: OpenSTA inside OpenROAD (pinned commit) with `set_propagated_clock [all_clocks]`, once on our SPEF and once on its own `estimate_parasitics -placement` with `setRC.tcl` (the clocks set propagated first, since the estimate leaves out ideal clock nets); per sink the arrival properties of `all_registers -clock_pins`, `report_clock_latency`, `report_clock_skew` and the endpoint slacks. Errors are ours minus the reference; rho is Spearman's rank correlation.

| Tree, parasitics | Latency rise, median / max error | Latency fall, median / max error | Clock slew rise, median / max error | Latency rho | Setup slack rho, median error | Hold slack rho, median error | Hold WNS ours / reference |
|---|---|---|---|---|---|---|---|
| Reference tree, our SPEF | 1.73 / 2.56 ps | 2.15 / 2.71 ps | 2.36 / 2.71 ps | 1.0000 | 0.9999, 18.3 ps | 0.9999, 1.2 ps | 453.69 / 452.47 ps |
| Reference tree, its extraction | 2.57 / 11.09 ps | 0.19 / 6.41 ps | 5.78 / 10.18 ps | 0.9939 | 0.9984, 1.6 ps | 0.9998, 2.5 ps | 453.69 / 450.57 ps |

The latencies are 1,299 to 1,442 ps (rise). On our SPEF every sink is within 3 ps, so the interim gate (rho at least 0.9) holds and the gate of 1 ps per sink, which waits for driver slew parity, does not hold (median 1.7 ps). The setup slacks carry the known data path difference of the correlate mode (median 16 to 18 ps on paths of about 200 ns); the setup WNS is 792,780.21 ps against 792,744.99 ps (reference tree, our SPEF). Global skew on the reference tree: 142.55 and 321.49 ps (rise, fall) against 142.8 and 321.6 ps on our SPEF, the same minimum and maximum pins; worst pair 1,200.22 ps against 1,198.6 ps, the same pair (a register launching into the clock gate).

Our tree: the corpus flow on sky130 up to `cts.refine` (`bench corpus pnr --stop-after cts_refine`, commit 292a662a9), the wire rates of the flow (`wire_signal` and `wire_clock` of `bench/reference/synth.toml`), OpenSTA on our SPEF and OpenROAD on its own estimate of the same placement with `setRC.tcl`. Latency of the rising edge at each register clock pin, ours minus the reference; the pins of clock gates are not compared, and `slink_rcv_clk` of serial_link.default is left out, since eight of its pins are behind an inverter, where the property of the reference has the time of the falling edge in it.

| Design, clock | Registers | Mean latency | Our SPEF: mean / largest error | Its own estimate: mean / largest error | Skew ours / our SPEF / its estimate |
|---|---:|---:|---:|---:|---:|
| ibex.minimal, `clk` | 1,963 | 1,854.7 ps | 5.0 / 5.9 ps | 1.3 / 12.1 ps | 96.8 / 97.8 / 94.9 ps |
| serial_link.default, `clk` | 279 | 923.2 ps | 3.7 / 3.9 ps | 6.4 / 11.1 ps | 83.2 / 83.0 / 83.3 ps |
| serial_link.default, `clk_reg` | 139 | 933.3 ps | 3.3 / 3.5 ps | 6.0 / 9.8 ps | 61.1 / 60.9 / 65.2 ps |
| serial_link.default, `clk_sl` | 1,301 | 1,203.1 ps | 4.7 / 5.5 ps | 3.3 / 6.6 ps | 58.3 / 57.7 / 64.6 ps |

So the two timers agree within 6 ps on the same wires and within 13 ps on wires of their own. Per um of spanning tree the clock nets have 0.21 fF in both between buffers, and 0.19 to 0.20 fF against 0.16 fF at the registers. The resistance is 0.15 to 0.16 ohm per um in our estimate and 0.8 to 1.9 ohm in the reference, which adds the vias of the tree. The wire rates matter more than the timer: at the rates of the signal wires, which the clock nets of a kit without a clock row take ([Extraction](/design/timing/extraction/#clock-nets)), our timer gave a tree of ibex.minimal (commit 0e96ae78b) a mean latency of 1,449 ps where the reference, on its own estimate, has 1,740 ps.

| ID | Question | Setup | Metric | Decision it settles |
|---|---|---|---|---|
| X1 | Does K = 4 distinct starts per endpoint keep the schedule? | K = 1, 4, 16 against exact pairs on `ibex-small` | Worst slack and TNS after scheduling, run time | C0-D11, K |
| X2 | Does the LP scheduler beat minimum mean cycle? | `mean_cycle` against `lp` on `ibex-small` and one corpus design | Worst slack, TNS, run time | D10 |
| X3 | What does the clock pre-pass cost? | Pre-pass against the full update on the 2 million sink synthetic design; counted launch arcs if the pre-pass exceeds 10 % | Time share of a full update | C0-D1 |
| X4 | Do per-vertex ranges pay for clock edits? | Per-vertex ranges against patching the sorted vectors, on a refine-like edit trace on the 2 million sink design | Time per edit | C0-D7 |
| X5 | Does the CPPR setting of OpenSTA change slacks on the C0 designs? | OpenSTA with CPPR off, same pin and same transition, on the C0 designs with OpenROAD's tree | Setup and hold slack differences per endpoint | C0-D9, the setting of the gate |
| X6 | Does propagated mode fit the memory budget? | Full propagated update on `mempool.minpool` | Bytes per pin per scenario | C0-D13 |

**Risk.** Without derates and CPPR, propagated timing has no on-chip variation, so long latencies look free. Reports show latency next to skew, and the build gate limits latency against the baseline.
