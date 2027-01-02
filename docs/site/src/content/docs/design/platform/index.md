---
title: Platform and database
description: The design tables, names, extensions and worker processes under every other group.
---

This group covers the parts of the design database that every engine uses: how names and buses are stored, how instances own their pins, how route segments are kept, how higher layers add their own data to a design, and how solvers and front ends run outside the tool process, how the flat view keeps the logical hierarchy, and how a flow script runs commands in one process.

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
6. [SAT solving](/design/platform/sat-solving/): the solver trait for equivalence checks and sweeping.
7. [Bit-vector solving](/design/platform/bit-vector-solving/): the solver for bit-vector formulas, with a checked proof of each unsatisfiable answer.
8. [Accepted command recovery](/design/platform/command-recovery/): explicit recovery of data, journal and allocator identity.
9. [Flat netlist and recorded hierarchy](/design/platform/hierarchy-record/): the flat view for floorplan, placement and timing, and the hierarchy kept in the design.
10. [Content identity](/design/platform/content-identity/): when two modules are one content, so synthesis and its checks work once per distinct module.
11. [Scheduled benchmark runs](/design/platform/scheduled-benchmarks/): the corpus benchmark on a spot VM, merged through pull requests.
12. [Phase recording](/design/platform/phase-recording/): the time of every step phase from the span layer.
13. [Flow scripts](/design/platform/flow-scripts/): a flow as a script that runs commands in one process, and the core its front ends share.
14. [Crate layering](/design/platform/crate-layering/): which crates read file formats and which may depend on them.
15. [Pass tests](/design/platform/pass-tests/): a pass tested on IR text, with CHECK lines, a function check and a mutation for each case.
16. [Example kit](/design/platform/example-kit/): the files the user guide runs on, where each comes from and how the release builds them.
17. [Build cache](/design/platform/build-cache/): the mbx cache of the dev shell, and builds of agent worktrees as batch jobs on a host pool.

## Allocator

### Decision

`siliconcraft`, the native `sc-ui` and `tile-route` use mimalloc (the crate `mimalloc`, MIT licence, default settings) as their global allocator. A process that `siliconcraft` starts from its own binary has it too. A build with the feature `tracy-alloc` uses the allocator of the memory profile instead, and the browser build of `sc-ui` keeps its default. No code calls `malloc_trim`.

The reason is the load of large designs, which is faster and holds less memory than with the system allocator. On the two smaller timing flows below the effect on peak memory depends on the design: lower on one, a little higher on the other.

### Evidence

Large load: with mimalloc, reading the instances of a DEF file in batches and planning its wiring on threads, the load of a design with a 16 GB checkpoint falls from 130 s to about 90 s to commit (load average 60 to 130). The checkpoints are byte-identical. The share of the allocator alone is not measured.

Timing flows: measured on 2026-11-04 with the `timing_estimate` flow on the sky130 netlists: pulp_c910 with 1.33 M cells and snitch_cluster with 3.67 M cells, on 16 cores. Runs were interleaved A/B, three pairs per design and thread count. The report files were byte-identical in every sample. Peak RSS was stable within 2 % across the samples, and the load average was between 2 and 32.

| Variant | Design | Peak RSS | Change |
| --- | --- | --- | --- |
| mimalloc 3.5.3, loaded with `LD_PRELOAD` | pulp_c910, N threads | 4011 to 4253 MiB | +6.0 % |
| mimalloc 3.5.3, loaded with `LD_PRELOAD` | pulp_c910, 1 thread | 3972 to 4011 MiB | +1.0 % |
| mimalloc 3.5.3, loaded with `LD_PRELOAD` | snitch_cluster, N threads | 11886 to 9828 MiB | -17.3 % |
| mimalloc 3.5.3, loaded with `LD_PRELOAD` | snitch_cluster, 1 thread | 11903 to 9825 MiB | -17.5 % |
| `malloc_trim(0)` after every step | pulp_c910, N and 1 threads | - | +1.0 % and -0.4 % |
| `malloc_trim(0)` after every step | snitch_cluster, N and 1 threads | - | -16.1 % and -18.3 % |

The changes are against the system allocator (glibc malloc). The pulp_c910 peak is live timer data in the timing report step, so no variant has memory to return there. On snitch_cluster about 2 GB is free memory that glibc keeps after reading and flattening. Both variants return it.

### What would change it

- A run of the load with only the allocator changed that shows no gain in time or peak memory.
- A worker-heavy flow measured the same way. The slang workers were not part of this measurement.
