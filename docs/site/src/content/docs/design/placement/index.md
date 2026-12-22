---
title: Placement
description: The placement model, global placement, legalisation and detailed placement.
---

This group covers the placement flow. It starts from the die, rows and pins of the [floorplan](/design/floorplan/). The placement engines read a private model built from a snapshot and return position arrays; a command commits them once.

```mermaid
flowchart TD
  fp["Floorplan: die, rows, pins"] --> pm["Placement model"]
  net["Netlist"] --> pm
  pm --> gp["Global placement"]
  gp -->|"overlapping positions"| lg["Legalisation"]
  lg -->|"legal positions"| dp["Detailed placement"]
  dp -->|"better wirelength, still legal"| db["Committed placement"]
  pm -.->|"wirelength, legality check"| db
```

## Pages, in reading order

1. [Placement model](/design/placement/placement-model/): the private model, the exact wirelength and the legality checker.
2. [Global placement](/design/placement/global-placement/): the electrostatic engine.
3. [Legalisation](/design/placement/legalisation/): cells onto sites with no overlap.
4. [Detailed placement](/design/placement/detailed-placement/): swaps and re-ordering on a legal placement.
5. [Placement quality](/design/placement/placement-quality/): the ISPD 2005 gate and the sweeps behind the `place.dp` defaults.
6. [Timing-driven placement](/design/placement/timing-driven-placement/): net weights from timing criticality and how they are bounded.
7. [Comparison with the reference flow](/design/placement/reference-comparison/): our placement against OpenROAD-flow-scripts on the same netlist, with and without `repair_design`.
8. [Wire demand](/design/placement/wire-demand/): the RUDY wire-demand map of a placed design and its density summary.
9. [Placement bundle](/design/placement/placement-bundle/): the exchange of a placement problem with another program, as hashed column files.
10. [Floorplan constraints over a hierarchy](/design/placement/blocks/): blocks over hierarchy paths, resolved into a floorplan part of the bundle.
