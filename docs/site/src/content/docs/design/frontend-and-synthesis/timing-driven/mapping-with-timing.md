---
title: Mapping with timing
description: The delay of a match, the delay-ranked cuts and passes, area recovery under required times, scope and splice, K covers per node and the cover objectives.
---

Not built yet. This page states the design the code follows. The mapper of today is on [Technology mapping](/design/frontend-and-synthesis/technology-mapping/): priority cuts ranked by area flow, an area-flow pass and two exact-area passes, with the smallest cell of each class.

## Decision

### Delay of a match

For each library cell and input pin the delay of an arc is `d = p + g*h_t`: the logical-effort line of the cell's fitted plane at the reference slew (see [Delay model](/design/library-and-delay/delay-model/)), at a target stage gain `h_t` (`map.gain`, default 4, the fanout-of-4 point [@sutherland99]). Rise and fall: the larger. Per NPN class the mapper uses the smallest usable cell, the one it would place. Inverters of a phase cost their own `d`.

The model does not depend on load, because loads are unknown while covering. It assumes that buffering and sizing hold each stage near `h_t`; that step is required after delay mapping (see [Sizing and buffering](/design/frontend-and-synthesis/timing-driven/sizing-and-buffering/)). The verdict is always the timer on the netlist.

**Fanout term.** A node whose structural load `C` (the smallest input capacitance of each fanout, plus `set_load` at outputs) exceeds `h_t` times the driver's input capacitance `C_in` gets the delay of an ideal buffer tree: `ceil(log_h_t(C / C_in))` stages of the reference buffer at gain `h_t` [@sutherland99; @rezvani03]. A select that drives thousands of loads is then not costed as one stage.

**Arrival of a candidate.** The maximum over its leaves of the leaf arrival plus `d` of that pin, through the NPN wiring, plus the fanout term of the root. Arrivals at cut points come from the [provider](/design/frontend-and-synthesis/timing-driven/slack-and-wire-models/).

### Passes

1. **Cuts by arrival.** In delay mode cuts are ranked by arrival, then area flow, then leaf count, then leaf IDs [@mishchenko07]. Area mode keeps today's ranking.
2. **Pass D, delay-optimal.** Per node and phase, the candidate of least arrival; ties by area flow, then the current order. Pass D alone is the delay-optimal cover under the model [@kukimoto98].
3. **Required times.** At cut-point outputs, from the provider. An output whose pass-D arrival exceeds its required time is relaxed to that arrival (the best the model can do) and counted in a note per module. Required times propagate backwards over the chosen cover.
4. **Area recovery under required times.** Today's area-flow pass, then the two exact-area passes, each choosing per node among candidates that meet the node's required time; required times are recomputed after each pass [@mishchenko07b; @chen04; @manohararajah06]. With infinite required times these are today's passes on the delay-ranked cuts.

```mermaid
flowchart TD
  prov["Provider: arrivals and required times"] --> cuts["Cuts ranked by arrival"]
  cuts --> d["Pass D: least arrival"]
  d --> req["Required times, relax missed outputs"]
  req --> af["Area flow under required times"]
  af --> ex1["Exact area under required times"]
  ex1 --> ex2["Exact area under required times"]
  ex2 --> splice["Splice into the netlist"]
```

### Objectives

`map.objective = area | delay | area_delay`. `area` is today's mapper, bit for bit. `delay` runs the passes above. `area_delay` ranks candidates by a weighted sum, `w_a * area_flow / A_ref + w_d * arrival / D_ref` (`map.weights`), next to the lexicographic rankings. Each is a `CoverObjective`: the ranking and acceptance rule of a pass.

### K covers per node

Each node and phase keeps up to K non-dominated (arrival, area flow) candidates (`map.covers`, default 1, the current behaviour). The list is truncated by arrival spacing, as the area-delay curves of [@chaudhary95] are. The required-time passes choose among the K. Memory is budgeted for K from the start: about 64 bytes per extra cover per node and phase.

### Scope and splice

`map.scope = all | critical | noncritical`.

- `critical` maps only the fan-in cones of endpoints whose provider slack is below `map.critical_slack`.
- `noncritical` maps the rest for area, under the required times of the critical part.
- The result is spliced into the netlist. Instances outside the scope keep their IDs, names and positions. The cut points between the scope and the rest are fixed boundaries with times from the provider.
- With `map.objective = delay` and no endpoint below the threshold, the command changes nothing and says so in a note.

The flow maps critical logic for delay, then buffers and sizes, then remaps the non-critical logic for area. Remapping under required times of only the logic that needs it follows [@mishchenko07b].

### Boundaries

The netlist keeps its modules and the timer reads the hierarchy flat. A port of a non-top module gets the arrival or required time of its pin in the flat view, so module boundaries are fixed budgets. Datapath regions are cut points too (see [Logic and datapath by slack](/design/frontend-and-synthesis/timing-driven/logic-and-datapath/)).

### Register builds

Register mapping already chooses a build by area and timing, with "cut depth times one level" as its data-path delay. It uses arrivals from the same model and the required time of the register's data pin from the provider instead.

### Knobs

| Knob | Default | Source |
|---|---|---|
| `map.objective` | `area` until the S1 gate | |
| `map.gain` | 4 | fanout-of-4 [@sutherland99]; measured |
| `map.fanout_term` | on | [@sutherland99; @rezvani03] |
| `map.scope` | `all` | |
| `map.critical_slack` | as `logic_opt.critical_slack` | measured |
| `map.covers` | 1 | [@chaudhary95]; measured |
| `map.weights` | measured | |
| `map.relax` | `per_output` | |

## Evidence

- The pass order (delay-optimal cover, required times, area recovery under them) is published for cut-based mapping [@mishchenko07; @mishchenko07b; @chen04] and is the structure the mapper already has: one switch of the ranking and a feasibility filter.
- Delay-optimal covering of a DAG under a load-independent model is optimal under that model [@kukimoto98].
- Gain-based mapping with discrete cell sizes [@hu03] shows the load-independent model holds when sizing follows.
- Area-delay curves per node [@chaudhary95] keep choices that a single cover per node loses; K = 1 is the special case.
- Tests: hand-made circuits where pass D must differ from the area cover (a chain against a balanced tree; a high-fanout node with and without the fanout term), with arrivals computed by hand from the lines; after recovery no node's arrival exceeds its required time except relaxed outputs, and dropping the feasibility filter makes a test fail; at infinite required time the delay-ranked recovery equals the area-ranked recovery where the rankings agree; scope `critical` with nothing below the threshold leaves the netlist unchanged.

## Revisit when

- A load-dependent model (binned loads, logical-effort load distribution) correlates better with slack after sizing.
- K above 1 does not move the frontier at the named points: K stays 1 and the memory goes.
- The splice boundaries cost more area than a full remap gains.
- Structural choices in the mapper land: cut sources change, the passes do not.
