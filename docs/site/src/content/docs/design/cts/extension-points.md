---
title: CTS extension points
description: The interfaces that keep other published clock methods possible, and the experiments that compare them.
---

## Decision

No CTS decision may make another published method hard to adopt or to compare by experiment. Each point below is an interface added from the start: its cost is small now and large later. The table records what each interface keeps open, the experiment that compares the alternatives, and what would change the default. Built: E1 (`TreeBuilder`, with `level_cluster` and `greedy_dme`, compared on the sky130 Ibex on [Tree building](/design/cts/tree-building/)), E3 (sink offsets, used for gate inputs), E7 (`DelayModel`, the characterised straight-line model) and E12 (hooks and `cts.adopt`); the others are the design the code follows.

```mermaid
flowchart TD
  sch["E5 SkewScheduler"] -->|"targets"| off["E3 Sink offsets"]
  grp["E4 Skew groups, user data"] --> tb["E1 TreeBuilder"]
  off --> tb
  buf["E2 Buffering"] --> tb
  dm["E7 DelayModel and CtsCost"] --> tb
  sc["E8 Per-scenario delays"] --> dm
  dist["E9 Distribution"] -->|"tap points"| tb
  tb --> site["E13 Nearest legal site"]
  tb --> ct["ctree"]
  hk["E12 Hooks and cts.adopt"] --> ct
  gp["E6 GatePolicy"] --> ct
  ct --> rt["E10 Routing guides and rules"]
  est["E11 ClockEstimator"] --> tb
  key["E14 ClockSinkKey"] --> ann["E16 Latency annotations"]
  pair["E18 Register-pair query"] --> sch
  sch -->|"Offset"| ann
  fi["E15 Clock pre-pass and forest index"] --> pair
  ws["E17 NetWireSource"] --> fi
  ml["E19 Move::Latency"] --> sch
```

## Table

| ID | Interface | Keeps open | Comparison experiment | What would change the default |
|---|---|---|---|---|
| E1 | `TreeBuilder`: sinks (offsets, groups, limits) in, a buffered, embedded tree out. Implementations: buffered greedy DME with buffering per merge (default), level-by-level electrically-limited clustering, generalised H-tree, multi-level top, bounded-skew DME, MMM, a fixed user topology | Level clustering and the H-tree [@han20], MMM [@jsk90], bounded skew [@cong98], blockage-aware trees [@shih10], hierarchical latency-load trees [@icts24] | DME against level clustering on sky130 and the ISPD CTS benchmarks: skew, latency, buffer area, clock wirelength, run time | A builder that wins skew and latency at equal or lower buffer area and wire |
| E2 | Buffering strategy inside the DME builder: per merge, minimum buffers, a post-pass on the embedded tree [@vanginneken90], inverter pairs | Buffered DME variants [@chen96; @tellez97] | Buffer count and latency per strategy | A strategy with fewer buffers at equal skew and slew |
| E3 | Sink offsets, early and late, as the only way to ask for a non-zero latency | Gates, macros, balance points, generated-clock balancing, useful skew [@tsao02; @ewetz17] | Offsets from different schedulers on the same builder | Not applicable; the interface is the point |
| E4 | Skew groups with a target per group; balance points and exceptions as user data from commands or a constraints file, recorded in the user data of the clock tree record; inter-clock groups | Bounded skew per group; generated clocks balanced with their master | Zero against bounded skew per group: wire and power against setup slack | A bound that saves wire or power at no slack loss |
| E5 | `SkewScheduler` on `RegisterGraph`: per timed pair the setup and hold slack at the current latencies, an appendable edge list, asymmetric per-sink earliest and latest bounds, fixed nodes, piecewise-linear cost terms (timing, skew sum, buffer count, power), the determinism contract on the trait; runs before CTS on ideal clocks | Minimum mean cycle [@albrecht99], LP [@fishburn90] in or out of process, sparse-graph sweep [@ewetz15], robust QP [@kourtev99], hold and power terms | Schedulers compared on worst slack, TNS and hold buffers added | A scheduler with better slack at acceptable run time |
| E6 | `GatePolicy`: keep, clone, merge, move | Gated clock routing [@ohpedram01], activity-driven design [@farrahi01] | Clock capacitance and enable slack per policy | A policy with lower clock capacitance at equal skew and enable slack |
| E7 | `DelayModel` for the inner loop (Elmore, Elmore wires with characterised buffers, a timer callback) and `CtsCost` (skew by default, slack with a skew bound, wire, buffer area, switched capacitance) as separate traits; refinement acceptance comes from `CtsCost` | Accurate timing in tuning [@contango10]; slack- and power-driven refinement | Skew error of each model against the timer and ngspice; skew against slack cost on the pinned designs | A model with lower error at acceptable run time; a cost with better slack at equal skew |
| E8 | Per-scenario delay vectors in builder, cost and scheduler traits, of length 1 with one scenario; the cost is the worst over scenarios | Multi-corner tree resynthesis [@roy14] | Skew across corners once several scenarios exist | Measured skew across corners favours resynthesis |
| E9 | `Distribution` stage that produces tap points that the trees below treat as roots; one tap, the clock source, by default | Multisource trees, meshes, spines, cross links [@rajaram08; @meshworks10; @restle01; @rajaram04] | Tree against multisource on a large design: skew under variation, power | A distribution with lower skew under variation at acceptable power |
| E10 | `ctree` planned topology as a routing guide override; a routing rule ID per node or level; characterisation keyed by wire rule | Clock routing with non-default rules and shielding | Post-route skew with and without guides and rules | Guides or rules that lower post-route skew at no routability loss |
| E11 | `ClockEstimator::estimate(view, dirty)`, a stateful API as for the routing estimate | Trial trees inside the placement and optimisation loops | Latency estimate error against `cts.build` per placement iteration | Not applicable |
| E12 | `ctree` transaction hooks on resize, insert, remove and move of clock cells, and `cts.adopt` | Trees built or imported from other tools; edits by optimisation steps (hold repair, concurrent clock and data) | Our refinement on an adopted tree against the same tree unrefined | Not applicable |
| E13 | A nearest-legal-site query used by embedding and relocation | Blockage-aware embedding [@shih10]; other legalisers | Delay error of embedding with and without the query | Not applicable |
| E14 | `ClockSinkKey` (instance path from the top, pin name), interned and persisted; the timer maps it to its flat pin | Per-module timing with per-instance context; block abstracts whose clock ports take `Absolute` annotations | Bytes per pin of the flat timer in propagated mode (X6 on [Timer requirements](/design/cts/timer-requirements/)) | Not applicable; the key keeps the format stable |
| E15 | Clock pre-pass entries per `ClockNet::reach` entry and the clock forest index (parent, depth, lowest common ancestor) | GBA or path-based CPPR [@uitimer14; @tau15], per-level skew, `cts.adopt` roles | Pre-pass cost against counted launch arcs (X3) | Counted launch arcs measure cheaper |
| E16 | `LatencyAnnotations` with the kind `Absolute` (network latency at the pin) and the writer of each entry; the stored form has a kind column | Estimates, schedules, macro and block latencies side by side; E3 sink offsets; a second kind for schedule targets | Not applicable | Schedule targets wanted as absolute latencies |
| E17 | `NetWireSource`, the wire of one net: `steiner` on every net, then `stored_topology` from `ctree`, `groute` from a global route and parasitics read from SPEF | D6, the routing estimate, imported parasitics | Clock skew with each source against OpenSTA on the same tree | Clock skew on Steiner wires outside the wire-model limits against an independent extraction; for stored topology, clock routing that does not follow it |
| E18 | The register-pair query: per endpoint, launch tag and edge the K worst paths with distinct start registers, setup and hold, slack at the current latencies | Local skew, every scheduler, regions of concurrent clock and data optimisation | K against exact pairs (X1) | K = 4 loses more than 1 % of the exact worst slack |
| E19 | `Move::Latency { sink, clock, delta }`, reserved in the cone evaluator | Sweep scheduler [@ewetz15], concurrent clock and data optimisation, hold repair | What-if slack against a committed update | Not applicable |

## How the points are used

- Each interface is an acceptance criterion of the work that builds the stage, not a separate task.
- An experiment records its inputs (design, library, corner, knob values) and the key numbers on the page of the stage. When an alternative wins, the default changes and the page is rewritten in place.
- The determinism contract holds for every implementation of a point: the same result at any thread count.
