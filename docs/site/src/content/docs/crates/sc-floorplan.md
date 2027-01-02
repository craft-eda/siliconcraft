---
title: sc-floorplan
description: Die, rows and I/O pins from the cell area of a netlist.
---

Layer 3. It may use any crate of a lower layer.

`sc-floorplan` owns the floorplan plan. It holds:

- `init`, which reads a snapshot and returns a plan of die, core, rows and I/O pin positions without changing the design,
- the placement of the I/O pins on the slots of [sc-pins](/crates/sc-pins/),
- the codes (prefix `FLP`).

It depends on `craft-api`, `craft-core`, `craft-db` and `sc-pins`. The command `floorplan.init` in `sc-app` applies the plan.

Design page: [Floorplan init](/design/floorplan/floorplan-init/).
