---
title: Comparison with the reference flow
description: How our placement is compared with OpenROAD-flow-scripts, like for like, and why the reference is pinned where it is.
---

Our placement is compared with the open reference flow, OpenROAD-flow-scripts (ORFS) with OpenROAD, on the same netlist. The reference runs ORFS itself, its stage scripts and platform settings unmodified, not our own script with OpenROAD commands. `cargo xtask bench corpus pnr --flow orfs` runs it; its inputs, stages and settings are on [ORFS reference flow, method](/benchmarks/orfs-method/).

## Decision

**Two comparisons.**

| Comparison | Ours | Reference |
| --- | --- | --- |
| Placement only | `place.global`, `place.legalize`, `place.detailed` | ORFS global placement (timing-driven and routability-driven, as the platform sets them), then its detailed placement, without `repair_design` |
| Placement and repair | our flow through its step that matches `repair_design` | ORFS through `3_4_place_resized` (`repair_design`) and `3_5_place_dp` |

ORFS's timing-driven global placement calls `repair_design` itself and, by default, keeps its changes [@openroad-gpl]. The reference sets `GPL_KEEP_OVERFLOW = 0` [@orfs-variables], so global placement reverts every such change and only uses it to weight nets [@orfs-global-place]; the global placement then holds no repair, and the whole repair is the `3_4_place_resized` stage [@orfs-resize]. The placement without repair is the ORFS detailed placement stage [@orfs-detail-place] run on that global placement, in a second flow variant. One global placement gives both reference placements.

**Same inputs.** Both flows read the netlist our synthesis wrote and the SDC our flow read (`bench corpus pnr` keeps both), with the same utilisation, aspect ratio, core margin and pin layers. ORFS skips synthesis with its own mechanism for a given netlist, `SYNTH_NETLIST_FILES` [@orfs-synth-preamble]. The command refuses a platform whose Liberty files or row site are not the kit's. On `asap7` it selects the corner of the kit's Liberty files (`CORNER = TC`, TT); the platform default is the fast corner `BC` [@orfs-asap7-config]. Every other setting is the platform's or the ORFS default, and the command prints each with its source.

**One measure.** Every placement is written as DEF and scored by the same code: `siliconcraft` reads the DEF and reports the wirelength, the setup timing and design rule violations with ideal clocks and the placement wire estimate, and the cells, buffers and area. `cargo xtask bench place-eval` scores a placed DEF ([Placement scoring, method](/benchmarks/place-eval-method/)); the ORFS row of `bench corpus pnr --flow orfs` is measured by the one judge of `bench corpus pnr` on the DEF the reference flow writes, with the wire RC of the ORFS platform.

**The ORFS pin.** ORFS commit `d4559fcdd0b460bada482e3f91d36c3bbcf0587c` (master, 2026-10-28) with OpenROAD `6556255d82c707820dd400e9b8cf331b378b735e` (2026-10-27), the OpenROAD that `nix develop .#ref` already builds. It is the first ORFS master commit whose OpenROAD submodule (`98c6045c`, 2026-10-27) is not older than our OpenROAD pin; the master commit before it points at an OpenROAD 731 commits older. The 61 OpenROAD commits between our pin and that submodule change global routing, IR drop analysis, multi-bit flop clustering and the timer update, and none of the floorplan, pin placement, global placement, `repair_design` or detailed placement commands that the stages run. ORFS is a separate fixed-output fetch (`nix/orfs.nix`, sparse: the flow scripts and the two platforms), so changing it rebuilds nothing else.

## What the reference changes in the netlist

ORFS edits the netlist before and during placement, and both reference placements carry these edits; ours do not. They are ORFS defaults and stay on: the reference is ORFS as its platforms run it.

| Stage | Edit [@orfs-floorplan; @orfs-global-place] |
| --- | --- |
| `1_synth` | `eliminate_dead_logic` removes cells that reach no output |
| `2_1_floorplan` | `repair_tie_fanout` gives each tie load its own tie cell; `repair_timing` unbuffers, sizes up and swaps pins on setup paths |
| `2_3_floorplan_tapcell` | tap cells (ours: `floorplan.tapcells` with the same cell and distance, see below) |
| `3_3_place_gp` | `remove_buffers`, then `buffer_ports` (a buffer on every input and output port) |

Measured on the corpus netlists (2026-11-06, the runs of the method page):

| Variant, kit | Our cells | Dead cells removed | Tie cells added | Taps | Buffers removed | Port buffers | Cells without repair | Cells with repair |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| ibex.minimal, sky130 | 17229 | 174 | 143 | 3762 | 389 | 412 | 20980 | 21593 |
| ibex.minimal, ASAP7 | 17988 | 190 | 1849 | 256 | 531 | 412 | 20224 | 20557 |
| serial_link.default, sky130 | 12554 | 910 | 2 | 3150 | 446 | 693 | 15042 | 15577 |
| serial_link.default, ASAP7 | 14643 | 1130 | 2275 | 236 | 585 | 693 | 16545 | 16821 |

The floorplan `repair_timing` sized up 181 cells (ibex.minimal) and 251 cells (serial_link.default) on ASAP7 and changed nothing on sky130, where the corpus SDC (in picoseconds) is read in the nanosecond unit of the Liberty file.

## Tap cells

Our flow places tap cells with `floorplan.tapcells` after `floorplan.init`, with the cell and distance of the reference platform (`bench/reference/synth.toml`, sources there): sky130 `sky130_fd_sc_hd__tapvpwrvgnd_1` every 14 um and no end caps; ASAP7 `TAPCELL_ASAP7_75t_R` every 25 um, also as end cap. The placement then has the fixed taps as ORFS has them. On ibex.minimal sky130 (2026-11-06, `--threads 4`) ours has 3939 taps in 200 rows and ORFS 3900 in 198 rows: the same pitch (13.8 um, 30 sites), the same first tap of the first row (x = 18.86 um) and no end caps on either side. The die differs by 0.6 % (553.4 um against 549.8 um) because the netlists differ, which accounts for the two rows. Half-perimeter wirelength of our placement without and with taps (`bench corpus pnr`, `--threads 4`, one run each on the same tree):

| Variant, sky130 | Without taps | With taps | Change | Peak resident set (MiB) |
| --- | --- | --- | --- | --- |
| ibex.minimal | 431595855 | 449302155 | +4.1 % | 128 to 148 |
| serial_link.default | 302579542 | 320634565 | +6.0 % | 148 to 147 |

With taps our ibex.minimal placement is 0.05 % away from ORFS without repair (449302155 against 449520875 on the same measure). Without taps it is 4 % shorter.

## Evidence

Half-perimeter wirelength in database units (1000 per um on both kits), one measure for all three placements, on the netlists and floorplans of `bench corpus pnr` (`--threads 4`) and `bench corpus pnr --flow orfs --from placement --from-dir DIR --to placement --no-repair` (20 threads). This table puts each instance pin at the mean of the centres of its shapes (OpenROAD `getAvgXY`), which on serial_link.default sky130 without repair gives 0.12 % more than the centre of their bounding box that the scoring uses:

| Variant, kit | Ours | ORFS without repair | ORFS with repair |
| --- | --- | --- | --- |
| ibex.minimal, sky130 | 415863637 | 429503244 | 487406344 |
| ibex.minimal, ASAP7 | 54557143 | 57099935 | 65819544 |
| serial_link.default, sky130 | 304112852 | 201168366 | 238257268 |
| serial_link.default, ASAP7 | 43106321 | 31162152 | 36059256 |

The numbers compare placements of different netlists (the table above): ORFS places port buffers and drops dead cells and the buffers of our synthesis. On serial_link.default the dead cells are 7 to 8 % of our cells. The ORFS stages through detailed placement took 49 s (serial_link.default, sky130) to 117 s (ibex.minimal, ASAP7) of wall time, global placement 16 s to 29 s of it.

Scored by `siliconcraft` (sky130, serial_link.default, from one `bench corpus pnr` run with the SDC copy in the units of the library; at commit `e01fd17a5f` OpenROAD, through a check command that has since been removed, agreed on the wirelength, the cells and the violating endpoints, and within 2.2 % on WNS):

| Placement | HPWL (dbu) | Cells | WNS (ns) | TNS (ns) | Violating endpoints |
| --- | --- | --- | --- | --- | --- |
| Our flow | 303866065 | 12554 | -7.358 | -8256.1 | 2255 |
| ORFS without repair | 191365887.5 | 15042 | -28.562 | -18410.2 | 2556 |
| ORFS with repair | 215521057.5 | 15229 | -5.863 | -6620.0 | 2038 |
| Our placer on the ORFS design of `3_2_place_iop` | 212226280 | 14795 | -5.564 | -6396.8 | 2036 |

Our placer on the ORFS design (its netlist, taps and pins) is 11 % longer than ORFS without repair and 30 % shorter than our flow. It keeps the 446 buffers of our synthesis and has a WNS of -5.6 ns; ORFS without repair has them removed by `remove_buffers`, gets back only the port buffers, and has -28.6 ns.

## Our placement in OpenROAD

OpenROAD reads our placed DEF as legal and leaves it where it is. Input: ibex.minimal, sky130, from `bench corpus pnr --threads 4` (17 372 cells, 200 rows), read with the platform `TECH_LEF` and `SC_LEF` of the ORFS pin. `check_placement -verbose` [@openroad-dpl] reports no violation of any class: site alignment, row orientation, overlap, padding, cells outside rows, power-rail orientation, blockages and fixed cells. `detailed_placement` [@openroad-dpl] in its default mode, with `-incremental` and with `-use_diamond_legalizer` moves no cell and flips none; the wirelength stays at 431 425 319 dbu (OpenROAD `getAvgXY`). Our rows are those of ORFS for the same netlist: site `unithd` with a step of 460 dbu, first row at (5060, 5440) in `N`, then `FS` and `N` alternating. The die differs only by the cell count of the netlist. ORFS also places 3762 fixed tap cells (`2_3_floorplan_tapcell`, see above); `check_placement` does not ask for them, and our flow places none.

Cells move when the placement has to take new cells. OpenROAD `clock_tree_synthesis` with the options of ORFS [@orfs-cts] and the buffers `clkbuf_4`, `clkbuf_8` and `clkbuf_16` puts its buffers on the placement, off the sites; `detailed_placement` (default or `-incremental`) then legalises them:

| Placement | Clock buffers added | Placed cells moved | HPWL before, after (um) |
| --- | --- | --- | --- |
| Ours, `place.global.target_density` 1.0 (default) | 321 | 14 408 of 17 372 | 444 081, 573 379 (+29 %) |
| Ours, `place.global.target_density` 0.6 | 399 | 343 of 17 433 | 1 302 472, 1 303 062 (+0.05 %) |
| ORFS without repair (`PLACE_DENSITY` 0.60 [@orfs-sky130hd-config]) | 377 | 326 of 17 218 | 446 536, 452 997 (+1.4 %) |

The cause is where the free space is, not a rule. At target density 1.0 [@eplace15, section 7.1, p. A:25] the cells pack into full runs: cut every row into windows of 20 sites, and 45 % of the windows are full and 48 % empty, and 98.5 % of the free sites are in gaps of more than 20 sites. In the ORFS placement 6 % are full and 7 % empty, and 34 % of the free sites are in such gaps. A clock buffer dropped into a full run overlaps its neighbours, and the negotiation legaliser of OpenROAD pushes them through the run: 1179 cells are illegal at its first iteration on ours and 247 on ORFS's, and it needs 612 iterations (53 s) on ours and 2 on ORFS's. At target density 0.6 our free space is spread like ORFS's (7 % of the windows full, 14 % empty) and the clock buffers fit, but our global placement stops at the iteration limit (`PLC0401`, overflow 0.155 after 3000 iterations) with 3 times the wirelength.

### Stage times of the reference flow

Corpus variants in `nix develop .#synth`: `cargo xtask bench corpus pnr --variant ID --kit KIT --jobs 1 --threads 4`, then in `nix develop .#ref`: `cargo xtask bench corpus pnr --flow orfs --variant ID --kit KIT --from placement --from-dir RUN --to placement --no-repair` (`RUN` the run folder of the first command; 20 threads, the physical cores of the host; load average below 2.5 at the start of each run), measured on 2026-11-06 with the same tree. Wall time in seconds and peak resident set (`ru_maxrss`) in MiB per stage:

| Stage | ibex.minimal sky130 | ibex.minimal ASAP7 | serial_link.default sky130 | serial_link.default ASAP7 |
| --- | --- | --- | --- | --- |
| `1_synth` | 2.1 s, 182 | 3.4 s, 255 | 1.7 s, 168 | 3.1 s, 244 |
| `2_1_floorplan` | 4.8 s, 206 | 37.6 s, 296 | 3.8 s, 191 | 14.7 s, 285 |
| `2_2_floorplan_macro` | 1.0 s, 151 | 2.5 s, 226 | 0.8 s, 145 | 2.5 s, 222 |
| `2_3_floorplan_tapcell` | 1.0 s, 151 | 2.5 s, 225 | 0.9 s, 145 | 2.5 s, 221 |
| `2_4_floorplan_pdn` | 2.0 s, 171 | 3.1 s, 246 | 1.8 s, 161 | 3.1 s, 239 |
| `3_1_place_gp_skip_io` | 1.9 s, 190 | 3.6 s, 265 | 1.4 s, 169 | 3.2 s, 251 |
| `3_2_place_iop` | 1.0 s, 156 | 2.6 s, 229 | 1.1 s, 148 | 2.5 s, 225 |
| `3_3_place_gp` | 24.2 s, 510 | 29.0 s, 636 | 16.2 s, 469 | 18.6 s, 593 |
| `3_4_place_resized` | 11.3 s, 334 | 15.7 s, 425 | 8.6 s, 310 | 10.2 s, 400 |
| `3_5_place_dp` | 14.6 s, 352 | 17.4 s, 449 | 12.3 s, 319 | 12.2 s, 417 |
| `3_5_place_dp` (no repair) | 13.2 s, 354 | 17.2 s, 449 | 9.7 s, 322 | 12.1 s, 420 |

CPU time of `3_3_place_gp`: 56.8 s, 59.6 s, 32.8 s and 38.1 s. Most of the time of `2_1_floorplan` on ASAP7 is the floorplan `repair_timing` (203.8 s of CPU time for ibex.minimal). Cells and wirelength of the two DEFs are under Evidence.

### Scoring the four placements

serial_link.default on sky130, the four placements of the comparison: our flow (`bench corpus pnr`, `placed.def`), ORFS without and with `repair_design` (`bench corpus pnr --flow orfs --no-repair`, `orfs-no-repair.def`, `orfs-repair.def`), and our placer (`place.global`, `place.legalize`, `place.detailed`) on the ORFS design of `3_2_place_iop` (its netlist, taps and pins). All four were made on 2026-11-06 with the same tree from the netlist and `flow.sdc` of one `bench corpus pnr` run, and scored with that SDC at 8 threads (load average 25 to 22 during the run, other jobs on the host).

| Placement | HPWL (dbu) | Cells | Buffers | Taps | Area (um^2) | WNS (ns) | TNS (ns) | Violating endpoints | Transition | Capacitance |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| Our flow | 303866065 | 12554 | 457 | 0 | 128062 | -7.358 | -8256.1 | 2255 | 1075 | 47 |
| ORFS without repair | 191365887.5 | 15042 | 693 | 3150 | 109962 | -28.562 | -18410.2 | 2556 | 6891 | 85 |
| ORFS with repair | 215521057.5 | 15229 | 880 | 3150 | 111810 | -5.863 | -6620.0 | 2038 | 103 | 7 |
| Our placer on the ORFS design | 212226280 | 14795 | 446 | 3150 | 119204 | -5.564 | -6396.8 | 2036 | 1036 | 39 |

No placement has a fanout violation (no fanout limit applies). The OpenROAD tables below were measured at commit `3602d017f4` with a check command that has since been removed. Scoring took 0.6 s to 1.4 s of wall time and 1.5 s to 1.9 s of CPU time per placement, with a peak resident set of 108 to 130 MiB; OpenROAD took 1.2 s to 1.8 s and about 300 MiB.

OpenROAD on the same files:

| Placement | HPWL (dbu) | Cells | WNS (ns) | TNS (ns) | Violating endpoints | Transition | Capacitance |
| --- | --- | --- | --- | --- | --- | --- | --- |
| Our flow | 303866065 | 12554 | -7.454 | -8255.0 | 2255 | 1926 | 72 |
| ORFS without repair | 191365887.5 | 15042 | -28.153 | -18280.0 | 2556 | 9067 | 81 |
| ORFS with repair | 215521057.5 | 15229 | -5.734 | -6583.9 | 2038 | 53 | 2 |
| Our placer on the ORFS design | 212226280 | 14795 | -5.618 | -6381.2 | 2036 | 1572 | 34 |

Routing, on tiles of 6.9 um over `met1` to `met5` (lengths in um; utilisation is demand over free track length; OpenROAD's is its global routing usage over capacity):

| Placement | RUDY peak | Demand | Capacity | Overflow (tiles) | Peak utilisation | Top 1 % | OpenROAD GCells | OpenROAD overflow | OpenROAD peak | Rank correlation |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| Our flow | 7.72 | 303 866.1 | 2 084 324.8 | 10.3 (1) | 1.029 | 0.755 | 5550 | 0 | 0.926 | 0.810 |
| ORFS without repair | 3.43 | 191 365.9 | 1 616 504.8 | 0 (0) | 0.514 | 0.375 | 5184 | 0 | 0.857 | 0.617 |
| ORFS with repair | 3.51 | 215 521.1 | 1 616 477.3 | 0 (0) | 0.527 | 0.396 | 5184 | 0 | 0.836 | 0.647 |
| Our placer on the ORFS design | 4.12 | 212 226.3 | 1 616 517.1 | 0 (0) | 0.640 | 0.523 | 5184 | 0 | 0.907 | 0.873 |

The routing numbers are from a second run on the same files with this change (8 threads, load average 46 to 39); the DEF of our placer on the ORFS design was written again by `io.write_def` with `special_via_form = "path"` (same placement, same wirelength). The four placements measure 0.62 to 0.87.

The wirelength, the cells and the violating endpoints are equal on all four; WNS differs by 1.0 % to 2.2 % and TNS by 0.01 % to 0.7 %, from the two delay calculators and the two Steiner tree builders on the same unit RC.

The design rule counts are compared pin by pin on the page [Delay calculation](/design/library-and-delay/delay-calculation/) ("Measurement: design-rule agreement with OpenSTA after placement"), with OpenSTA on our SPEF and on OpenROAD's own wires. On the same wires the lists differ only at pins within 1.2 percent of their limit. On OpenROAD's wires the misses above 1.05 of the limit, and the capacitance misses, are nets whose Steiner tree is longer in OpenROAD's estimate (a Prim-Dijkstra tree with alpha 0.3 on every net, against FLUTE up to 11 pins in ours).

## What would change it

- Netlist edits that dominate the difference, once the placements are scored by timing as well: then the reference turns them off with their documented ORFS variables (`SKIP_REPAIR_TIE_FANOUT`, `SKIP_FLOORPLAN_REPAIR_TIMING`, `DONT_BUFFER_PORTS`), and the page states which. `remove_buffers` has no such variable; it runs whenever global placement is timing-driven.
- A new OpenROAD pin: the ORFS pin moves to the first master commit whose OpenROAD submodule is not older than it.
- Our flow buffering ports: the comparison then includes them on both sides.
- A target density below 1.0 that converges with the wirelength of 1.0: then the placement leaves room for clock buffers, and the cells that OpenROAD moves after clock tree synthesis are measured again.
