---
title: Floorplan
description: The die, rows, routing tracks and I/O pins, tap cells, and the power grid.
---

This group covers the floorplan: the steps that make the die, the placement rows, the routing tracks, the I/O pins, the tap and end cap cells and the power grid before cells are placed. Placement and routing read what these steps build.

```mermaid
flowchart TD
  net["Netlist"] -->|"cell area"| fp["Floorplan init"]
  fp -->|"die, rows, pins"| sn["Supply nets"]
  fp -->|"pin geometry"| pr["Pin rules and pin steps"]
  pr -->|"fixed pins"| plc
  plc -->|"cell places"| asg["Pin assignment"]
  asg -->|"pins"| plc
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
2. [Pin rules](/design/floorplan/pin-rules/): the I/O pin rules in the design, the pin steps and their check.
3. [I/O pin assignment](/design/floorplan/pin-assignment/): the pins by the placed cells, and its place in the flow.
4. [Routing tracks](/design/floorplan/routing-tracks/): the track rule, the platform rules and the one query of the tracks of a layer.
5. [Power grid](/design/floorplan/power-grid/): supply nets, patterns, strategies, execution, the check, tap and end cap cells and the default plan.
6. [Macro placement](/design/floorplan/macro-placement/): macros placed by hand with checks, and the share of the wirelength gap to the reference flow that its macro positions explain.
7. [Automatic macro placement](/design/floorplan/automatic-macro-placement/): the interface of the macro placers and the hierarchical placer.
8. [Pad adapters](/design/floorplan/pad-adapters/): the sky130 pad cells behind the pad wrapper of OpenTitan, which pad per pad type and which pad inputs are tied.
9. [Chip floorplan](/design/floorplan/chip-floorplan/): the floorplan of a chip with its pad ring, macros and core ring, the data of a row, and OpenTitan Earl Grey on sky130.
