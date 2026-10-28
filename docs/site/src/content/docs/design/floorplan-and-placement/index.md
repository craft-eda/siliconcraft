---
title: Floorplan and placement
description: The die, global placement, legalisation and detailed placement.
---

This group covers the placement flow. The floorplan makes the die, rows and pins from the cell area. The placement engines read a private model built from a snapshot and return position arrays; a command commits them once.

```mermaid
flowchart TD
  net["Netlist"] -->|"cell area"| fp["Floorplan init"]
  fp -->|"die, rows, pins"| pm["Placement model"]
  net --> pm
  pm --> gp["Global placement"]
  gp -->|"overlapping positions"| lg["Legalisation"]
  lg -->|"legal positions"| dp["Detailed placement"]
  dp -->|"better wirelength, still legal"| db["Committed placement"]
  pm -.->|"wirelength, legality check"| db
```

## Pages, in reading order

1. [Floorplan init](/design/floorplan-and-placement/floorplan-init/): the die, rows and I/O pins.
2. [Placement model](/design/floorplan-and-placement/placement-model/): the private model, the exact wirelength and the legality checker.
3. [Global placement](/design/floorplan-and-placement/global-placement/): the electrostatic engine.
4. [Legalisation](/design/floorplan-and-placement/legalisation/): cells onto sites with no overlap.
5. [Detailed placement](/design/floorplan-and-placement/detailed-placement/): swaps and re-ordering on a legal placement.
6. [Placement quality](/design/floorplan-and-placement/placement-quality/): the ISPD 2005 gate and the sweeps behind the `place.dp` defaults.
7. [Timing-driven placement](/design/floorplan-and-placement/timing-driven-placement/): net weights from timing criticality and how they are bounded.
