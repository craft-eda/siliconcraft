---
title: Comparison with the reference flow
description: How our placement is compared with OpenROAD-flow-scripts, like for like, and why the reference is pinned where it is.
---

Our placement is compared with the open reference flow, OpenROAD-flow-scripts (ORFS) with OpenROAD, on the same netlist. The reference runs ORFS itself, its stage scripts and platform settings unmodified, not our own script with OpenROAD commands. `cargo xtask bench ref-pnr` runs it; its inputs, stages, settings and per-stage numbers are on [Reference placement, method](/benchmarks/ref-pnr-method/).

## Decision

**Two comparisons.**

| Comparison | Ours | Reference |
| --- | --- | --- |
| Placement only | `place.global`, `place.legalize`, `place.detailed` | ORFS global placement (timing-driven and routability-driven, as the platform sets them), then its detailed placement, without `repair_design` |
| Placement and repair | our flow through its step that matches `repair_design` | ORFS through `3_4_place_resized` (`repair_design`) and `3_5_place_dp` |

ORFS's timing-driven global placement calls `repair_design` itself and, by default, keeps its changes [@openroad-gpl]. The reference sets `GPL_KEEP_OVERFLOW = 0` [@orfs-variables], so global placement reverts every such change and only uses it to weight nets [@orfs-global-place]; the global placement then holds no repair, and the whole repair is the `3_4_place_resized` stage [@orfs-resize]. The placement without repair is the ORFS detailed placement stage [@orfs-detail-place] run on that global placement, in a second flow variant. One global placement gives both reference placements.

**Same inputs.** Both flows read the netlist our synthesis wrote and the SDC our flow read (`bench corpus pnr` keeps both), with the same utilisation, aspect ratio, core margin and pin layers. ORFS skips synthesis with its own mechanism for a given netlist, `SYNTH_NETLIST_FILES` [@orfs-synth-preamble]. The command refuses a platform whose Liberty files or row site are not the kit's. On `asap7` it selects the corner of the kit's Liberty files (`CORNER = TC`, TT); the platform default is the fast corner `BC` [@orfs-asap7-config]. Every other setting is the platform's or the ORFS default, and the command prints each with its source.

**One measure.** Every placement is written as DEF and scored by one command, `cargo xtask bench place-eval` ([Placement scoring, method](/benchmarks/place-eval-method/)): `sc` reads the DEF and reports the wirelength, the setup timing and design rule violations with ideal clocks and the placement wire estimate, and the cells, buffers and area. OpenROAD scores the same files as an agreement check, with the wire RC of the ORFS platform on both sides.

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

Half-perimeter wirelength in database units (1000 per um on both kits), one measure for all three placements, on the netlists and floorplans of `bench corpus pnr` (`--threads 4`) and `bench ref-pnr` (20 threads). This table puts each instance pin at the mean of the centres of its shapes (OpenROAD `getAvgXY`), which on serial_link.default sky130 without repair gives 0.12 % more than the centre of their bounding box that `bench place-eval` uses:

| Variant, kit | Ours | ORFS without repair | ORFS with repair |
| --- | --- | --- | --- |
| ibex.minimal, sky130 | 415863637 | 429503244 | 487406344 |
| ibex.minimal, ASAP7 | 54557143 | 57099935 | 65819544 |
| serial_link.default, sky130 | 304112852 | 201168366 | 238257268 |
| serial_link.default, ASAP7 | 43106321 | 31162152 | 36059256 |

The numbers compare placements of different netlists (the table above): ORFS places port buffers and drops dead cells and the buffers of our synthesis. On serial_link.default the dead cells are 7 to 8 % of our cells. The ORFS stages through detailed placement took 49 s (serial_link.default, sky130) to 117 s (ibex.minimal, ASAP7) of wall time, global placement 16 s to 29 s of it.

Scored with `bench place-eval` (sky130, serial_link.default, from one `bench corpus pnr` run with the SDC copy in the units of the library; OpenROAD agrees on the wirelength, the cells and the violating endpoints, and within 2.2 % on WNS):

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

## What would change it

- Netlist edits that dominate the difference, once the placements are scored by timing as well: then the reference turns them off with their documented ORFS variables (`SKIP_REPAIR_TIE_FANOUT`, `SKIP_FLOORPLAN_REPAIR_TIMING`, `DONT_BUFFER_PORTS`), and the page states which. `remove_buffers` has no such variable; it runs whenever global placement is timing-driven.
- A new OpenROAD pin: the ORFS pin moves to the first master commit whose OpenROAD submodule is not older than it.
- Our flow buffering ports: the comparison then includes them on both sides.
- A target density below 1.0 that converges with the wirelength of 1.0: then the placement leaves room for clock buffers, and the cells that OpenROAD moves after clock tree synthesis are measured again.
