---
title: Formats and IO
description: The readers and writers for netlists, placements, constraints and parasitics.
---

This group covers how designs enter and leave the tool. Readers classify every construct of their format and write into the database in one transaction. Writers take a snapshot. The timing and placement groups get their file data through these pages.

```mermaid
flowchart TD
  vin["Verilog netlist"] --> db["Design database"]
  din["DEF"] --> db
  bin["Bookshelf"] --> bm["Bookshelf masters"]
  bm -->|"synthetic library"| db
  bin --> db
  sdc["SDC file"] -->|"typed commands"| db
  db --> ties["Tie cells"]
  ties -->|"no constant nets"| out["DEF and Bookshelf writers"]
  db --> vout["Verilog writer"]
  db -->|"net parasitics"| spef["SPEF writer"]
  db -->|"delays and checks"| sdfw["SDF writer"]
  db -->|"placed and routed layout"| gds["GDS stream out"]
```

## Pages, in reading order

1. [Verilog netlists](/design/formats-and-io/verilog-netlists/): the structural gate-level reader, loader and writer.
2. [DEF import](/design/formats-and-io/def-import/): the commands that read and write DEF.
3. [Bookshelf masters](/design/formats-and-io/bookshelf-masters/): how a design without a cell library gets masters.
4. [Tie cells](/design/formats-and-io/tie-cells/): the step that removes constant nets before DEF or Bookshelf is written.
5. [SDC reader](/design/formats-and-io/sdc-reader/): the Tcl subset that the constraint reader accepts.
6. [SPEF reader and writer](/design/formats-and-io/spef/): the parasitics reader and writer.
7. [Interconnect model file](/design/formats-and-io/interconnect-model/): all wire data of a technology in one file.
8. [Reference rule for wires](/design/formats-and-io/interconnect-rule/): from that file to the capacitance and resistance of a piece of wire.
9. [SDF writer](/design/formats-and-io/sdf-writer/): the delays and timing checks of the timer for a gate-level simulator.
10. [SAIF reader](/design/formats-and-io/saif/): the switching activity reader.
11. [GDS stream out](/design/formats-and-io/gds-stream-out/): the layout stream writer and its layer map.
12. [Waveform reader](/design/formats-and-io/waveform-reader/): the VCD and FST reader for activity and sampling.
