---
title: Timing-driven synthesis
description: How slack, wire models, delay-aware mapping, buffering and sizing, logic moves and datapath choice enter synthesis.
---

This section covers timing-driven synthesis: the stages, the crates, the commands, the decisions behind them and the interfaces that keep other published methods possible. The timer view of stage S0, `sc_timing::Timing`, is built and read by the remap, the scoped map and the datapath choice (see [Slack and wire models](/design/frontend-and-synthesis/timing-driven/slack-and-wire-models/)). For the rest the pages state the design the code follows, and the [capability matrix](/overview/capabilities/) holds the status of each part.

Timing enters synthesis in five places. The timer gives synthesis boundary times and slack. A wire model makes that slack reflect wires. The mapper chooses covers by arrival and recovers area under required times. A buffering and sizing step makes the timing of a mapped netlist meaningful. Logic optimisation and datapath choice act where slack is negative, as moves the timer judges.

## Stages

Each stage ends with a gate on the [verification](/design/frontend-and-synthesis/timing-driven/verification/) page.

| Stage | Delivers |
|---|---|
| B Baseline | A clean area-only sweep of the benchmark corpus, with timing recorded (worst and total negative slack, maximum fanout, maximum slew) in `correlate` mode and by OpenSTA; equivalence proved |
| S0 Timing for synthesis | The timer view `sc_timing::Timing` in the gain regime; boundary times of a region; slack per net and per instance; the `timing.drc` query; SDC design-rule limits supported |
| W Wire model | The `WireModel` interface; `none`, Liberty wire-load models, calibrated tables and the trial placement; refresh after large changes; the correlation harness against placed and routed timing; a default per technology |
| S1 Delay-oriented mapping | Delay per match at a target gain on a recorded library view; one structural load model with the fanout term; delay-ranked cuts; the delay-optimal pass; area recovery under required times; the critical-set selector; scope and splice with a map record; shared modules mapped once; register builds by arrival; K covers per node; the `area_delay` objective |
| S2 Buffering and sizing | The crate `sc-opt`; the stage `buffer` (built: clustered buffer trees for the nets at the high-fanout threshold, per module segment, on a trial placement) and `opt.size`; the move interface with rollback; a report of drivers it cannot fix |
| S3 Logic optimisation by slack | Cone replacement moves; delay commands on the critical cones by slack class as the first move policy |
| S4 Datapath by slack | `datapath` stage (built: the adder architecture chosen before the map from the times of a trial map); region boundaries as cut points; reselection as a swap move per region |

```mermaid
flowchart TD
  bit["Bit IR after logic_opt"] --> dp["datapath: trial map, adder choice"]
  dp --> m0["map: first netlist"]
  m0 --> prov["Timing: gain regime"]
  wire["WireModel: none, wlm, table, trial"] --> prov
  prov -->|"slack classes"| lo["Logic moves: ReplaceCone"]
  prov -->|"boundary times"| md["map scope=critical"]
  lo --> md
  md --> buf["buffer stage"]
  buf --> size["opt.size"]
  size --> ma["map scope=noncritical"]
  ma --> ver["Verdict: OpenSTA after OpenROAD place and route"]
  buf -.->|"refresh"| wire
```

Every stage from S1 on is judged on placed and routed timing, on sky130 and on the open predictive kits GT2N and ASAP7 [@gt2n; @asap7-16].

## Crates

| Crate | Layer | Holds |
|---|---|---|
| `sc-synth` | existing | The `WireModel` trait and the region times from `Timing`, the delay-aware mapper, the logic move policies, the datapath catalogue |
| `sc-timing` | existing | The timer view `Timing` in its regime: boundary times, slack per net and per instance, the figures |
| `sc-opt` | L3, new | The remap of the critical region and the datapath choice on `Timing`; buffering, sizing, the move kinds and the move loop with rollback |
| `sc-app` | existing | The trial placement overlay |

`sc-synth` reads the timer view `sc_timing::Timing` for the times of a region and of a round; `sc-opt` judges its moves on it. `sc-opt` is also the optimisation crate after placement, which adds placement-aware moves to the same loop.

No maintained Rust crate does technology mapping, fanout optimisation or gate sizing; the search is repeated before `sc-opt` is created.

## Commands

| Command | Kind | Requires | Provides | Invalidates |
|---|---|---|---|---|
| `map` stage | mutation | bit, library, constraints | netlist | as today |
| `map` stage (`delay`, `area_delay`, or a `map.scope`) | mutation, cancellable | same; uses `netlist` when it holds | netlist | placed, legal, parasitics |
| `logic_opt` stage (slack mode) | mutation, cancellable | bit; checks `netlist` and `constraints` at start | | netlist |
| `datapath` stage | mutation, cancellable | bit, library, constraints | datapath | netlist |
| The stage `buffer` | mutation, cancellable | library, netlist, constraints | | placed, legal, parasitics |
| `opt.size` | mutation, cancellable | library, netlist, constraints | | placed, legal, parasitics |
| `timing.drc` | query | library, netlist | | |

Contracts are static, so a command checks optional inputs at start and gives an error naming the missing fact, as `timing.wire = steiner` does with `TIM0404`. Each mutation commits once. The trial placement of the wire model commits nothing.

The flow with timing:

```
lower
dce
logic_opt              (area script)
io.read_sdc
datapath               (adder architecture from the times of a trial map)
map                    (first netlist; the timer view reads it)
logic_opt              (slack mode: cone replacement moves)
map    scope=critical
uniquify              (a block used more than once gets one copy per use, before the stage buffer)
buffer                                 (trial placement inside; wire model refreshed after it)
opt.size
map    scope=noncritical
ties
synth.check
```

## Pages, in reading order

1. [Slack and wire models](/design/frontend-and-synthesis/timing-driven/slack-and-wire-models/): the timer view and its gain regime, the wire model interface, the trial placement and the correlation gate.
2. [Mapping with timing](/design/frontend-and-synthesis/timing-driven/mapping-with-timing/): the delay model, the passes, scope and splice, K covers and the objectives.
3. [Sizing and buffering](/design/frontend-and-synthesis/timing-driven/sizing-and-buffering/): design-rule repair, fanout trees, gain-based sizing, greedy upsizing and area recovery.
4. [Optimisation engine](/design/frontend-and-synthesis/timing-driven/engine/): the endpoint search of the published resizer, its moves, its journal and the placed worst-slack phase.
5. [Restructuring on the placed netlist](/design/frontend-and-synthesis/timing-driven/placed-restructuring/): the phase `restructure` of `optimize`, which covers the critical logic of a placed netlist again, repairs the result and keeps it when the placed timer is better.
6. [Area recovery on the placed netlist](/design/frontend-and-synthesis/timing-driven/placed-area-recovery/): the phase `recovery` of `optimize`, which takes cells one size down after the setup repair while the design rules hold and every setup endpoint keeps the margin.
7. [Logic and datapath by slack](/design/frontend-and-synthesis/timing-driven/logic-and-datapath/): the move loop, cone replacement, delay commands by slack class, datapath regions and swaps.
8. [Late cofactoring before the map](/design/frontend-and-synthesis/timing-driven/late-cofactoring/): the pass `late_cofactor` of the stage `logic_opt`, which moves a signal that enters the cone of a failing root deep to a select at the root.
9. [Judging synthesis by endpoint group](/design/frontend-and-synthesis/timing-driven/endpoint-groups/): the measurement `bench corpus groups`, which sizes a synthesised design with no wires and reports the achieved period of each endpoint group.
10. [Verification](/design/frontend-and-synthesis/timing-driven/verification/): external verdicts, technologies, benchmarks and the gate of each stage.
11. [Extension points](/design/frontend-and-synthesis/timing-driven/extension-points/): the interfaces that keep other methods possible and the experiments that compare them.

## Decisions

Every decision has its evidence and its revisit condition here or on the page in the last column.

| Decision | Evidence | Revisit when | Page |
|---|---|---|---|
| A clean area-only corpus sweep comes before the delay stages; S0 and W start at once | Every gate is a change against the area-only flow; S0 and W change no netlist | Never for the order; the sweep's list of excused designs is set at its review | [Verification](/design/frontend-and-synthesis/timing-driven/verification/) |
| Slack comes from timing a first, area-mapped netlist with the real timer | SDC, exceptions, latches and clock gates are then exact; a Bit IR timing view would need Bit IR names for every SDC query, which exist only for ports and registers | A design is too large to map twice, or the Bit IR view correlates as well | [Slack and wire models](/design/frontend-and-synthesis/timing-driven/slack-and-wire-models/) |
| The timer view reads a netlist in the gain regime | Without buffers, NLDM slack of a first netlist ranks fanout, not logic depth; gain-based synthesis holds the stage gain fixed so delay does not depend on load [@otten98; @kudva02; @hu03] | The rank-correlation gate picks another mode on a technology | [Slack and wire models](/design/frontend-and-synthesis/timing-driven/slack-and-wire-models/) |
| Synthesis times with no wire; the choice comes from rank correlation against placed and routed timing | Wire delay is a large share of path delay in advanced nodes [@alpert07; @alpert08]; wire-load tables are a poor predictor [@gopalakrishnan02] | A commercial-grade kit, or a model that wins on every technology | [Slack and wire models](/design/frontend-and-synthesis/timing-driven/slack-and-wire-models/) |
| The mapper uses a load-independent, gain-based delay per match plus a fanout term | Loads are unknown during covering; the gain model matches the fitted delay lines and the buffering that follows [@sutherland99; @hu03] | A load-dependent model correlates better with slack after sizing | [Mapping with timing](/design/frontend-and-synthesis/timing-driven/mapping-with-timing/) |
| Delay-ranked cuts, a delay-optimal pass, then the existing area passes under required times | Published pass order [@mishchenko07; @mishchenko07b; @chen04; @kukimoto98] on the structure the mapper already has | The area cost at loose constraints exceeds its gate | [Mapping with timing](/design/frontend-and-synthesis/timing-driven/mapping-with-timing/) |
| `map.scope` with a netlist splice; delay mapping does nothing when timing is met | Remapping only critical logic keeps the rest of the netlist, its names and positions | Splice boundaries cost more area than a full remap gains | [Mapping with timing](/design/frontend-and-synthesis/timing-driven/mapping-with-timing/) |
| Up to K non-dominated covers per node, K = 1 by default; a weighted `area_delay` objective | Area-delay curves per node [@chaudhary95] keep choices a single best cover loses | The frontier at K above 1 is not better at the named points | [Mapping with timing](/design/frontend-and-synthesis/timing-driven/mapping-with-timing/) |
| Post-map buffering and sizing in a new crate `sc-opt`, without Lagrangian sizing; the buffer trees cluster sinks on the trial placement, per module segment | The open reference flow buffers and resizes after mapping; design-rule repair and greedy sizing are published and simple [@karandikar07; @fishburn85]; bottom-up clustering of sinks [@alpert02] | Sizing after placement replaces it on every gated design | [Sizing and buffering](/design/frontend-and-synthesis/timing-driven/sizing-and-buffering/) |
| Logic changes and datapath swaps are moves judged by the timer's what-if, with rollback | One acceptance rule for every kind of change; timer-driven restructuring [@singh88] | A move kind whose prediction the cone check rejects too often | [Logic and datapath by slack](/design/frontend-and-synthesis/timing-driven/logic-and-datapath/) |
| Restructuring on the placed netlist is a block of covers and repair judged by the placed timer, on by default | Faster in every pair at one missed point of the open designs, inside the run-to-run range at the others, for a whole setup repair per round | The median is better at every missed point, the area stays close and a round costs less than a whole repair | [Restructuring on the placed netlist](/design/frontend-and-synthesis/timing-driven/placed-restructuring/) |
| Area recovery on the placed netlist is one size step per cell per pass under the setup margin, judged by the placed timer, on by default | Less cell area in every pair of runs on the open kits, met points stay met, the worst slack of a missed point no worse in the median, for 2.8 to 3.6 times the run time of the setup steps at a missed point [@fishburn85; @chen04] | The area is not lower at a point, a met point is missed, or a judge that costs less per step exists | [Area recovery on the placed netlist](/design/frontend-and-synthesis/timing-driven/placed-area-recovery/) |
| Datapath region boundaries are hard cut points; reselection is a swap per region | A swap stays local and the region's pins stay stable; the area lost at boundaries is measured | The measured boundary loss exceeds what reselection gains | [Logic and datapath by slack](/design/frontend-and-synthesis/timing-driven/logic-and-datapath/) |
| The verdict comes from external tools: OpenSTA after OpenROAD place and route; reference rows from Yosys plus ABC and OpenROAD repair | Our own timing numbers are self-checks; the open flow [@ajayi19] is independent code | A packaging problem blocks a tool | [Verification](/design/frontend-and-synthesis/timing-driven/verification/) |
| Time and memory figures are targets, not gates | They are estimates, not measurements of our code | A budget gate sets numbers from measurements | [Verification](/design/frontend-and-synthesis/timing-driven/verification/) |

## Scope

- Clock nets belong to clock tree synthesis; synthesis leaves them alone.
- One scenario, as the timer.
- Lagrangian sizing, cloning and retiming belong to optimisation after placement. The trial placement of the wire model gives wire delay; the stage `buffer` also reads its positions to cluster sinks, and no other move does.
