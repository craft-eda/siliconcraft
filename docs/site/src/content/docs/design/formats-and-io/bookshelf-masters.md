---
title: Bookshelf masters
---

## Decision

A Bookshelf design has no cell library: each node has its own size and each net pin its own offset. `sc_io::bookshelf::masters` groups the nodes into masters, and `sc_libbuild::source` turns the masters into a synthetic library source for `build_synthetic`.

- Two nodes share a master when their size, kind and ordered pin list are equal. A pin list is the net pins of the node in `.nets` order, each with its direction and offset; a missing offset is `(0, 0)`. A node listed twice on a net has two pins.
- Masters are numbered by their first node in `.nodes` order and named `m<k>`. Master pins are named `p<i>`, `i` counted in Bookshelf order. `Masters::pin_of[n][k]` gives `i` for pin `k` of net `n`. A library sorts pins by name, so `p10` comes before `p2` there; the loader maps through the pin name, not through the position. A pin on a node that `.nodes` does not list gets `Masters::UNKNOWN_NODE`, which the loader reports.
- A node with more than 65535 pins is `BKS0110`, because a library master numbers its pins with 16 bits.
- Kinds map to classes: a movable node is `Core` with the core site; `terminal` is `Block` and `terminal_NI` is `Cover`, both without a site.
- One Bookshelf unit is one micron. Knobs `lib.synthetic.scale` (database units per Bookshelf unit, from 1, default 1) and `lib.synthetic.unit_delay_ps` (default 1.0 ps) are hashed into the `.sclib` input hash. `scale` has provenance `measured:ispd2005` and `unit_delay_ps` is `proposed`. A pin position or size that is not a whole number of database units at the chosen scale is `LB0002`, and a position or row value in the design is `BKS0109`; both messages name `lib.synthetic.scale`, its value and the smallest multiple of it that makes the value exact. When no scale up to 1000000 does, the message says so and gives no advice. A node name listed twice in `.nodes` is `BKS0111`, and more than `u32::MAX` masters is `BKS0112`.

`sc_io::bookshelf::load` takes a library set built in memory (`LibSet::from_libraries`), which has no file, so a checkpoint of a design loaded that way cannot be reloaded (`DB0107`; see "Library sets"). The in-memory path needs no follow-up: a caller that needs resume uses the command `io.read_bookshelf`, which writes the library to its `sclib` parameter and records that path and the body digest in the set. A resume reopens the file and checks the digest, so a missing or changed file is `DB0107`, never a stale library. The path is stored as given; a resume from another working directory with a relative path fails the same way.

## Evidence

- The synthetic library rule is spec section 4.1: one routing layer without R or C, one core site, unit delay on every input to output pair.
- Scale, measured with `cargo xtask ispd2005-stats` on the eight ISPD 2005 benchmarks (`SC_ISPD2005`, `nix develop .#bench`). The helper reads each design with `sc_io::bookshelf::read`, groups the nodes, and checks every library length: node sizes, pin positions (`size/2 + offset`) and row site width and height. Every value in all eight designs is a whole number, although about half of the nodes have an odd width or height (their pin offsets are half units that cancel the half size). The minimal exact scale is therefore 1, and the default is 1. A design that needs more gets `LB0002` with the scale to use, never a rounded value.
- The unit delay is a relative scale only; no timing-driven result in this repository depends on its value, so it stays `proposed`.
- Masters per benchmark (nodes, masters, nodes per master, nodes with an odd width or height):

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

- Load through `io.read_bookshelf`, measured with `cargo xtask bench ispd2005 --load` on the same benchmarks (`nix develop .#bench`, two runs, optimised build, nodes and nets as read, library built with default knobs). The time covers reading, grouping, building the synthetic library and loading the design. The peak resident set size over all eight loads in one process was 7629948 KiB (7.28 GiB, `VmHWM`, load average 23 to 30), and bigblue4 alone peaks at 7631104 KiB (7.28 GiB), so the largest of the eight sets the peak (see "Library build cost" for the figures before arc records were shared). The host has 61.9 GiB of RAM (`MemTotal` in `/proc/meminfo`) and 16 cores. The time columns below come from earlier runs with the eager validator (see "Library build cost"). Whether a CI runner has the memory for it stays open.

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

## Library build cost

`build_synthetic` validates the library once and serialises it once. The body digest is the `body_blake3` header field of the encoded bytes, the value `Library::digest` computes, so it needs no second validation. The validator names a field with `format_args!`, so a name is formatted only when a check fails; the messages and error values are the same as with eager names (`nan_is_rejected` and `non_finite_names_a_table_and_a_fit_field` pin the exact names of a pin, a delay, a table and a fit field). The `.sclib` bytes and the digest are fixed: `tests/synthetic_bytes.rs` builds a fixed-seed generated design (3000 cells, 40 to 80 pins on every 97th, terminals) and pins the blake3 of the bytes, the digest and the length.

- Cost on adaptec1 (211447 nodes, 14061 masters, release build, `cargo xtask bench ispd2005 --load --only adaptec1`): total load 2.8 to 8.7 s and user CPU 2.2 to 3.1 s over three runs, at a load average of 21 to 42 on 16 cores, so the figures are a range. Peak resident set size was 1.9 GiB before arc records were shared and is 1.0 GiB now.
- Evidence for the choice: timing the stages of `build_synthetic` on adaptec1 with the eager names and the double validation (load average about 40) gave masters 0.36 s, family assignment 0.03 s, `validate` 3.0 s, `encode` 3.3 s and `digest` 3.4 s; the two validations were about 85% of the build. The same bench gave total load 12.4 to 17.6 s and user CPU 11.6 to 12.4 s over three runs.
- The bigblue4 pair, 73.6 s before and 29.1 s after, is one run each and not controlled: the earlier run states no load average and the later one ran at load 29. Only the adaptec1 ranges and the stage timings are repeated measurements.
- Memory: every synthetic arc has the same delay, so `build_synthetic` makes one table record and one fit record and every arc points to them (`Arc` in `TimingArc`). The `.sclib` bytes do not change, because the file stores the records inline per arc; `tests/synthetic_bytes.rs` pins the bytes of the generated design and of a small Liberty library, and the Liberty pin was taken from the build before this change. The Liberty build shares equal records with `ArcInterner` (first seen wins, compared by body bytes), takes its digest from the header like the synthetic build, and `encode` serialises the body into the output buffer, so it holds one copy of the file and not two.
- Evidence: bigblue4 has 50244 masters and 5585022 arcs; before sharing the library alone took about 4.4 GiB (7.05 GiB resident after the build against 2.7 GiB before it) and the encoded file is 1.29 GB. Peak resident set size, `--only`, optimised build, same host (61.9 GiB, 16 cores), one run each for the after column (load average 30 to 37 for bigblue4 and 34 to 36 for adaptec1); the before column comes from earlier runs at load averages between 20 and 56 that were not recorded per run:

| Benchmark | Before: peak RSS, load time | After: peak RSS, load time |
| --- | --- | --- |
| adaptec1 | 1963900 KiB (1.87 GiB), 1.99 s | 1033244 KiB (0.99 GiB), 2.11 s |
| bigblue4 | 11602276 KiB (11.1 GiB), 17.8 s | 7631104 KiB (7.28 GiB), 32.7 s |

  The times are not controlled, so only the memory figures are evidence of the change: three runs after the change gave bigblue4 peaks of 7590804, 7631104 and (all eight in one process) 7629948 KiB, and times of 22.6 s (load average 50), 27.2 s and 32.7 s, which follow the machine load. The bigblue4 synthetic path does not use `ArcInterner` (it builds one record and points every arc at it), so its time change comes from load, not from the interner.

## Loading

The loader (`sc_io::bookshelf::load`) stores one instance per node, in `.nodes` order, under one module with no ports. A net pin finds its library pin by the name `p<i>`, because the library sorts pins by name. The die is the bounding box of the rows. A row of one site is one `Sitewidth` long and stores no step; if its `Sitespacing` differs from the width, one note counts such rows (`BKS0119`), so the spacing is not kept and the writer gives the width as the spacing. Fixed nodes that do not lie inside the die are counted in one note (`BKS0113`) and the die does not grow. A design with more than 4294967295 nodes, nets, net pins, terminals or rows is `BKS0116`. A reader stops after 100 errors in one file with `BKS0118`.

## Writing

The writer (`sc_io::bookshelf::write`) takes a flat design and gives the `.aux`, `.nodes`, `.nets`, `.pl` and `.scl` text; there is no `.wts`. Lengths are exact decimals in microns, which needs a DBU per micron of the form 2^a 5^b (`BKS0201`). A node is a `terminal` for a `Block` master, a `terminal_NI` for a `Cover` master and movable otherwise. A pin offset is the centre of the bounding box of the master pin's shapes, relative to the cell centre. The pins of one node are written in the numeric order of their `p<i>` names, so reading the output back gives the same masters. The library digest differs from that of the first read, because it covers the bytes of the input files; a second write and read keeps both the files and the digest. A row of one site stores no step, so its `Sitespacing` is the site width. A row with an orientation other than N and a pin with the direction internal have no Bookshelf form; they are written as `Siteorient : 1` and as `B`, and one note counts them (`BKS0212`). A pin on a constant net is an error (`BKS0205`): the net needs a tie cell, which `synth.insert_ties` adds (see [tie cells](/design/formats-and-io/tie-cells/)). A constant net without pins is skipped. An unplaced movable instance is written at (0, 0) with `N`, the position the database stores for it, and counted in one note (`BKS0206`); the file has no unplaced status, so it reads back as placed. A `Block` or `Cover` instance that is not fixed is an error (`BKS0207`). Writing a design twice gives the same files. For a design loaded from Bookshelf and without unplaced instances, reading the files gives a design that is `content_eq`. For any other design the read renames masters and pins to `m<k>` and `p<i>`, names the site `core` and drops unconnected pins, so it is not `content_eq`.

## Commands

`io.read_bookshelf` reads `.nodes`, `.nets`, `.pl`, `.scl` and an optional `.wts` (the `.aux` file is not read), groups the masters, builds the synthetic library with the `lib.synthetic` knobs, writes it to `sclib` and loads the design in one transaction. The top module is named after the file stem of `.nodes`. A path without a file stem is `BKS0117`. It provides the facts `library`, `netlist`, `floorplan` and `placed`. The files are declared inputs and `sclib` an output, and the `lib.synthetic` knobs are declared, so the step hash covers all of them. An error of any stage, including the loader, commits nothing and writes no `.sclib`. Notes of the reader and the loader are diagnostics of the step. Without rows the placement site is 1 by 1, the design has no die and one note says so (`BKS0115`).

`io.write_bookshelf` requires `netlist` and `floorplan` and writes `.aux`, `.nodes`, `.nets`, `.pl` and `.scl`. The five files must share one directory (`BKS0203`), because the `.aux` file lists base names; directories are compared after making them absolute and dropping `.` components. Notes of the writer, such as `BKS0206`, are diagnostics of the step.

## Revisit when

- A placer needs per-node pin names or per-instance offsets: masters then lose the grouping or the loader keeps a side table.
- The unit delay is measured or taken from a publication.
