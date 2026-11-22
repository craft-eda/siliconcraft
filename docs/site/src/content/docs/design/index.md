---
title: Design decisions
description: How the tool is built, as thirteen groups of decision records.
---

Each page under this section records one design decision as it stands now:

- **Decision:** what the code does.
- **Evidence:** the published sources and our own measurements behind it. Measurements give the inputs (PDK, library, corner), the method, and the key numbers.
- **Revisit when:** the data or condition that would change the decision.

Pages describe the current decision only. When a decision changes, the page is rewritten; git keeps the history. Raw experiment code and full results are not kept; the page keeps the gist needed to trust and reproduce the decision.

## The whole tool

Every step reads a design from the database and commits a new epoch of it. A flow is a tree of steps; each step writes a checkpoint, so a run can stop, resume, undo and be replayed.

```mermaid
flowchart TD
  rtl["RTL sources"] --> fe["Frontend and elaboration"]
  fe -->|"slang exchange"| wir["Word IR"]
  wir --- bir["Bit IR"]
  lib["Liberty and LEF"] --> lb["Library build"]
  v["Verilog, DEF, Bookshelf"] --> net["Netlist in the database"]
  lb -->|"compiled library"| net
  net --> fp["Floorplan"]
  fp -->|"die, rows, pins"| gp["Global placement"]
  gp -->|"positions"| lg["Legalisation"]
  lg -->|"legal positions"| dp["Detailed placement"]
  sdc["SDC constraints"] --> tm["Timing with constraints"]
  lb --> tm
  net --> tm
  dp --> tm
  tm -->|"wires and incremental update"| tm
  tm -->|"slack and paths"| rep["Reports"]
  tm -->|"net parasitics"| spef["SPEF"]
  dp --> out["DEF, Verilog, Bookshelf"]
  net -.-> ck["Checkpoints and flows"]
  dp -.-> ck
  ck --> sh["Interactive shell and watch"]
```

Solid arrows carry design data. Dotted arrows are the checkpoint that each step writes. The Word IR and the Bit IR are the two stored forms of the synthesis circuit; no command converts one into the other yet, and the netlists that the physical flow reads come from Verilog, DEF or Bookshelf files.

## The groups

The groups follow the order in which their steps first appear in the flow. Platform, tools, formats, library and timing serve every step, so they sit where a reader first needs them.

1. [Platform and database](/design/platform/): the design tables, names, extensions and worker processes that every other group builds on.
2. [Tools and UI](/design/tools-and-ui/): step contracts, flows, the run directory, the terminal UI.
3. [Formats and IO](/design/formats-and-io/): the readers and writers for netlists, placements, constraints and parasitics.
4. [Library and delay](/design/library-and-delay/): the compiled library, library sets and the cell delay model.
5. [Frontend and synthesis](/design/frontend-and-synthesis/): RTL to Word IR, the Bit IR, and the reference flow that the results are compared with.
6. [Timing](/design/timing/): the timing graph, constraints, wires, the incremental update and the correlation gate.
7. [Floorplan](/design/floorplan/): the die, rows and I/O pins, and the power grid.
8. [Placement](/design/placement/): the placement model, global placement, legalisation and detailed placement.
9. [Clock tree synthesis](/design/cts/): the clock graph, tree building, refinement, useful skew and what the timer must provide.
10. [Routing](/design/routing/): global and detailed routing, pin access, repair and how they are verified.
11. [Power](/design/power/): leakage, internal and switching power per instance and the activity of the nets.
12. [Power intent](/design/power-intent/): UPF as the one source of power intent, the sandboxed reader, the candidates for the connectivity step and the guard.
13. [Equivalence check](/design/equivalence-check/): the settings and rules that the independent sequential equivalence check follows.
