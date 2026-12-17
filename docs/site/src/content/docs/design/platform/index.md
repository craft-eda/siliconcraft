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
7. [Accepted command recovery](/design/platform/command-recovery/): explicit recovery of data, journal and allocator identity.
8. [Flat netlist and recorded hierarchy](/design/platform/hierarchy-record/): the flat view for floorplan, placement and timing, and the hierarchy kept in the design.
9. [Content identity](/design/platform/content-identity/): when two modules are one content, so synthesis and its checks work once per distinct module.
10. [Scheduled benchmark runs](/design/platform/scheduled-benchmarks/): the corpus benchmark on a spot VM, merged through pull requests.
11. [Phase recording](/design/platform/phase-recording/): the time of every step phase from the span layer.
12. [Flow scripts](/design/platform/flow-scripts/): a flow as a script that runs commands in one process, and the core its front ends share.
13. [Crate layering](/design/platform/crate-layering/): which crates read file formats and which may depend on them.
14. [Pass tests](/design/platform/pass-tests/): a pass tested on IR text, with CHECK lines, a function check and a mutation for each case.
15. [Example kit](/design/platform/example-kit/): the files the user guide runs on, where each comes from and how the release builds them.
16. [Build cache](/design/platform/build-cache/): builds of agent worktrees as batch jobs on a host pool, through the mbx cache of each host.

## Allocator

### Decision

The siliconcraft tool and its workers use the system allocator (glibc malloc). No allocator crate is linked, and no code calls `malloc_trim`.

The rule was fixed before the runs. Another allocator is adopted when, on the pulp_c910 and snitch_cluster.default timing flows, peak RSS drops by at least 10 %, CPU time is no worse than 3 % at comparable load and the outputs are byte-identical. Otherwise `malloc_trim(0)` at the step boundary is adopted when it meets the same rule. Neither option met the rule on both designs, so neither is used.

### Evidence

Measured on 2026-11-04 with the `timing_estimate` flow on the sky130 netlists: pulp_c910 with 1.33 M cells and snitch_cluster with 3.67 M cells, on 16 cores. Runs were interleaved A/B, three pairs per design and thread count. The report files were byte-identical in every sample. Peak RSS was stable within 2 % across the samples, and the load average was between 2 and 32.

| Variant | Design | Peak RSS | Change |
| --- | --- | --- | --- |
| mimalloc 3.5.3, loaded with `LD_PRELOAD` | pulp_c910, N threads | 4011 to 4253 MiB | +6.0 % |
| mimalloc 3.5.3, loaded with `LD_PRELOAD` | pulp_c910, 1 thread | 3972 to 4011 MiB | +1.0 % |
| mimalloc 3.5.3, loaded with `LD_PRELOAD` | snitch_cluster, N threads | 11886 to 9828 MiB | -17.3 % |
| mimalloc 3.5.3, loaded with `LD_PRELOAD` | snitch_cluster, 1 thread | 11903 to 9825 MiB | -17.5 % |
| `malloc_trim(0)` after every step | pulp_c910, N and 1 threads | - | +1.0 % and -0.4 % |
| `malloc_trim(0)` after every step | snitch_cluster, N and 1 threads | - | -16.1 % and -18.3 % |

The pulp_c910 peak is live timer data in the timing report step, so neither allocator has memory to return there. On snitch_cluster about 2 GB is free memory kept after reading and flattening. Both variants return it. The rule needs the drop on both designs, and pulp_c910 does not reach it with either variant.

### What would change it

- A peak that is freed memory kept by the allocator on both designs. An example is a timer peak that falls below the read and flatten peak, which would make the pulp_c910 peak return memory too.
- A worker-heavy flow measured the same way. The slang workers were not part of this measurement.
