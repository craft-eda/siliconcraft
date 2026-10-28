---
title: sc-floorplan
description: Die, rows and I/O pins from the cell area of a netlist.
---

Layer 3. It may use any crate of a lower layer.

`sc-floorplan` owns the floorplan plan. It holds:

- `init`, which reads a snapshot and returns a plan of die, core, rows and I/O pin positions without changing the design,
- the I/O pin placement on the core boundary, with snapping to the track pitch of a layer,
- the codes (prefix `FLP`).

It depends on `sc-api`, `sc-core` and `sc-db`. The command `floorplan.init` in `sc-app` applies the plan.

Design page: [Floorplan init](/design/floorplan-and-placement/floorplan-init/).
