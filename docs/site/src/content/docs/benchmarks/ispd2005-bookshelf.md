---
title: ISPD 2005 Bookshelf load
description: Masters, load time and peak memory of reading the ISPD 2005 benchmarks into the database.
sidebar:
  order: 7
---

The [method page](/benchmarks/ispd2005-method/) gives the inputs and the commands. The loader and the synthetic library are described on [Bookshelf masters](/design/formats-and-io/bookshelf-masters/). The tables were written by hand from the output of the commands named with them; no result file is recorded. These sections name no build commit where they were first written.

## Masters

Command: `cargo xtask ispd2005-stats` (`nix develop .#bench`, `SC_ISPD2005`), which prints nodes, masters, nodes per master and odd-size nodes per benchmark.

Masters per benchmark (nodes, masters, nodes per master, nodes with an odd width or height):

| Benchmark | Nodes | Masters | Nodes per master | Odd-size nodes |
| --- | --- | --- | --- | --- |
| adaptec1 | 211447 | 14061 | 15.04 | 103840 / 11.50 |
| adaptec2 | 255023 | 20594 | 12.38 | 105627 / 9.20 |
| adaptec3 | 451650 | 31830 | 14.19 | 240347 / 17.18 |
| adaptec4 | 496045 | 24176 | 20.52 | 266754 / 29.29 |
| bigblue1 | 278164 | 13681 | 20.33 | 135096 / 7.20 |
| bigblue2 | 557866 | 16219 | 34.40 | 328255 / 4.81 |
| bigblue3 | 1096812 | 19526 | 56.17 | 613806 / 44.52 |
| bigblue4 | 2177353 | 50244 | 43.34 | 1224892 / 92.78 |

## Load

Load through `io.read_bookshelf`, measured with `cargo xtask bench ispd2005 --load` on the same benchmarks (`nix develop .#bench`, two runs, optimised build, nodes and nets as read, library built with default knobs). The time covers reading, grouping, building the synthetic library and loading the design. The peak resident set size over all eight loads in one process was 7629948 KiB (7.28 GiB, `VmHWM`, load average 23 to 30), and bigblue4 alone peaks at 7631104 KiB (7.28 GiB), so the largest of the eight sets the peak (see "Library build" for the figures before arc records were shared). The host has 61.9 GiB of RAM (`MemTotal` in `/proc/meminfo`) and 16 cores. The time columns below come from earlier runs with the eager validator (see "Library build"). Whether a CI runner has the memory for it stays open.

| Benchmark | Nodes | Terminals | Nets | Pins | Rows | Load time (s), run 1 / run 2 |
| --- | --- | --- | --- | --- | --- | --- |
| adaptec1 | 211447 | 543 | 221142 | 944053 | 890 | 10.15 / 11.50 |
| adaptec2 | 255023 | 566 | 266009 | 1069482 | 1170 | 9.33 / 9.20 |
| adaptec3 | 451650 | 723 | 466758 | 1875039 | 1944 | 19.72 / 17.18 |
| adaptec4 | 496045 | 1329 | 515951 | 1912420 | 1944 | 34.73 / 29.29 |
| bigblue1 | 278164 | 560 | 284479 | 1144691 | 890 | 12.60 / 7.20 |
| bigblue2 | 557866 | 23084 | 577235 | 2122282 | 1566 | 7.29 / 4.81 |
| bigblue3 | 1096812 | 1293 | 1123170 | 3833218 | 2316 | 158.44 / 44.52 |
| bigblue4 | 2177353 | 8170 | 2229886 | 8900078 | 2694 | 306.12 / 92.78 |

The times vary a lot between runs on this shared machine (bigblue4: 306 s and 93 s), so they are an order of magnitude only. Load time does not grow with size alone (bigblue2 loads faster than adaptec1).

## Library build

Cost on adaptec1 (211447 nodes, 14061 masters, release build, `cargo xtask bench ispd2005 --load --only adaptec1`): total load 2.8 to 8.7 s and user CPU 2.2 to 3.1 s over three runs, at a load average of 21 to 42 on 16 cores, so the figures are a range. Peak resident set size was 1.9 GiB before arc records were shared and is 1.0 GiB now.

The bigblue4 pair, 73.6 s before and 29.1 s after, is one run each and not controlled: the earlier run states no load average and the later one ran at load 29. Only the adaptec1 ranges and the stage timings (on [Bookshelf masters](/design/formats-and-io/bookshelf-masters/#library-build-cost)) are repeated measurements.

Evidence: bigblue4 has 50244 masters and 5585022 arcs; before sharing the library alone took about 4.4 GiB (7.05 GiB resident after the build against 2.7 GiB before it) and the encoded file is 1.29 GB. Peak resident set size, `--only`, optimised build, same host (61.9 GiB, 16 cores), one run each for the after column (load average 30 to 37 for bigblue4 and 34 to 36 for adaptec1); the before column comes from earlier runs at load averages between 20 and 56 that were not recorded per run:

| Benchmark | Before: peak RSS, load time | After: peak RSS, load time |
| --- | --- | --- |
| adaptec1 | 1963900 KiB (1.87 GiB), 1.99 s | 1033244 KiB (0.99 GiB), 2.11 s |
| bigblue4 | 11602276 KiB (11.1 GiB), 17.8 s | 7631104 KiB (7.28 GiB), 32.7 s |

The times are not controlled, so only the memory figures are evidence of the change: three runs after the change gave bigblue4 peaks of 7590804, 7631104 and (all eight in one process) 7629948 KiB, and times of 22.6 s (load average 50), 27.2 s and 32.7 s, which follow the machine load. The bigblue4 synthetic path does not use `ArcInterner` (it builds one record and points every arc at it), so its time change comes from load, not from the interner.
