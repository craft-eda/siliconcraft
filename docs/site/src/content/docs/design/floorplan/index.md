---
title: Floorplan
description: The die, rows and I/O pins, and the power grid.
---

This group covers the floorplan: the steps that make the die, the placement rows, the I/O pins and the power grid before cells are placed. Placement and routing read what these steps build.

```mermaid
flowchart TD
  net["Netlist"] -->|"cell area"| fp["Floorplan init"]
  fp -->|"die, rows, pins"| sn["Supply nets"]
  sn --> plan["Power grid plan"]
  plan --> pdn["Power grid execution"]
  fp -->|"die, rows, pins"| plc["Placement"]
  pdn -->|"rails and straps as obstacles"| plc
  pdn -->|"special wiring as obstacles"| rt["Routing"]
```

## Pages, in reading order

1. [Floorplan init](/design/floorplan/floorplan-init/): the die, rows and I/O pins.
2. [Power grid](/design/floorplan/power-grid/): patterns, strategies, execution and the default plan.
