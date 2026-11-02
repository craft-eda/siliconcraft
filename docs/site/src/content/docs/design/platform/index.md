---
title: Platform and database
description: The design tables, names, extensions and worker processes under every other group.
---

This group covers the parts of the design database that every engine uses: how names and buses are stored, how instances own their pins, how route segments are kept, how higher layers add their own data to a design, and how solvers and front ends run outside the tool process, and how the flat view keeps the logical hierarchy.

```mermaid
flowchart LR
  readers["Readers and writers"] -->|"names, buses"| names["Names and buses"]
  names --> tables["Design tables"]
  pins["Instance pin lists"] --> tables
  segs["Route segments"] --> tables
  tables -->|"snapshots"| engines["Engines"]
  ext["Extension sections"] -->|"word, bit, rtl"| tables
  tables -->|"sections"| ck["Checkpoints"]
  ext --> ck
  engines -->|"jobs"| wk["Worker processes"]
  sat["SAT solving"] --> wk
```

The tables hold netlist and placement data. Extensions hold the data of the layers above the database. Engines read snapshots and send heavy jobs to pinned worker binaries.

## Pages, in reading order

1. [Names and buses](/design/platform/names-and-buses/): how every reader and writer stores names.
2. [Instance pin lists](/design/platform/instance-pin-lists/): how an instance finds its pins.
3. [Route segments](/design/platform/route-segments/): the table of wire segments.
4. [Extension sections](/design/platform/extension-sections/): how the word and bit levels store data in a design and in checkpoints.
5. [Worker processes](/design/platform/worker-processes/): solvers and front ends as separate processes.
6. [Snapshot retained-size accounting](/design/platform/snapshot-accounting/): bounded accounting of snapshot allocations.
7. [SAT solving](/design/platform/sat-solving/): the solver trait for equivalence checks and sweeping.
8. [Accepted command recovery](/design/platform/command-recovery/): explicit recovery of data, journal and allocator identity.
9. [Flat netlist and recorded hierarchy](/design/platform/hierarchy-record/): the flat view for floorplan, placement and timing, and the hierarchy kept in the design.
