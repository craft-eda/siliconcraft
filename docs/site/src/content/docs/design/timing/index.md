---
title: Timing
description: The timing graph, constraints, wires, the incremental update and the correlation gate.
---

This group covers the timer in `sc-timing`. It builds one levelised graph from a source, resolves the stored constraints against it, estimates the wires, and follows the epochs of the database so that an edit recomputes only what changed.

```mermaid
flowchart TD
  db["Design database"] -->|"TimingSource"| tg["Timing graph"]
  cm["Constraint model"] -->|"typed commands"| cr["Constraint resolution"]
  tg --> cr
  cr -->|"clocks, I/O delays"| te["Timing engine"]
  tg --> te
  dcalc["Delay calculation"] -->|"cell delays"| te
  st["Steiner trees"] -->|"wire trees"| te
  te -->|"slack, paths"| rep["Reports"]
  db -->|"change log"| inc["Incremental timing"]
  inc -->|"dirty vertices"| te
  te -.->|"compared with"| corr["Timing correlation"]
```

## Pages, in reading order

1. [Timing engine crate](/design/timing/timing-engine/): the crate, its core types and its place in the layers.
2. [Timing graph](/design/timing/timing-graph/): the levelised pin graph and its source.
3. [Constraint model](/design/timing/constraint-model/): how a design stores its constraints.
4. [Constraint resolution](/design/timing/constraint-resolution/): from stored commands to clocks and delays.
5. [Steiner trees](/design/timing/steiner-trees/): the routing tree of one net.
6. [Incremental timing](/design/timing/incremental-timing/): what an edit recomputes.
7. [Corners, modes and scenarios](/design/timing/corners-and-modes/): several libraries and constraint sets in one timer.
8. [Parasitic extraction](/design/timing/extraction/): RC networks of routed nets from the pattern tables.
9. [Timing correlation references](/design/timing/timing-correlation/): the gate against two open-source timers.
10. [Timing speed](/design/timing/timing-speed/): the speed targets, the trace format and the knob measurements.

Cell delays come from [Library and delay](/design/library-and-delay/); the SDC file is read by the [SDC reader](/design/formats-and-io/sdc-reader/).
