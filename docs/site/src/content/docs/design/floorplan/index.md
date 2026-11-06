---
title: Floorplan
description: The die, rows, routing tracks and I/O pins, tap cells, and the power grid.
---

This group covers the floorplan: the steps that make the die, the placement rows, the routing tracks, the I/O pins, the tap and end cap cells and the power grid before cells are placed. Placement and routing read what these steps build.

```mermaid
flowchart TD
  net["Netlist"] -->|"cell area"| fp["Floorplan init"]
  fp -->|"die, rows, pins"| sn["Supply nets"]
  fp -->|"rows"| tap["Tap and end cap cells"]
  tap --> pdn
  sn --> plan["Power grid plan"]
  plan --> pdn["Power grid execution"]
  fp -->|"die, rows, pins"| plc["Placement"]
  fp -->|"tracks"| rt
  pdn -->|"rails and straps as obstacles"| plc
  pdn -->|"special wiring as obstacles"| rt["Routing"]
```

## Pages, in reading order

1. [Floorplan init](/design/floorplan/floorplan-init/): the die, rows and I/O pins.
2. [Routing tracks](/design/floorplan/routing-tracks/): the track rule, the platform rules and the one query of the tracks of a layer.
3. [Power grid](/design/floorplan/power-grid/): supply nets, patterns, strategies, execution, the check, tap and end cap cells and the default plan.
