---
title: Macro placement
description: Macros placed by hand with checks, the flow around fixed macros, and how much of the wirelength gap to the reference flow its macro positions explain.
---

## Decision

**Manual placement is a step of its own.** `floorplan.place_macro` places block instances (LEF `CLASS BLOCK`) where the user says and with the status the user says (`fixed` or `placed`). The positions come from exactly one source: a list in the step, a TOML file of `[[macro]]` tables (`instance`, `at_um`, `orient`), or a placed DEF, whose components that are block instances of the design give their location and orientation. A position is the lower-left corner of the placed outline, the DEF component location [@lefdef58]; an orientation is a DEF orientation. Macros the step does not name stay where they are. The planning is `sc_floorplan::macro_place`, which reads a snapshot and returns the placements or the first failure; the command commits them in one transaction, so a failed run leaves the design and the epoch. The step chooses nothing: no position, orientation, halo or channel is computed or defaulted. The reference flow has the same construct, `place_macro` with a lower-left location and an orientation [@openroad-mpl]; the step is named after the construct, as `floorplan.place_pin` is.

```mermaid
flowchart LR
  src["macros, file or placed DEF"] --> chk["sc_floorplan::macro_place"]
  chk -->|"placements"| tx["one transaction"]
  tx --> halo["floorplan.macro_halos"]
  halo --> tap["floorplan.tapcells"]
  tap --> pdn["power grid"]
  pdn --> gp["place.global, legalize, detailed"]
```

**Checks, in input order, each with its own code.** An instance the design does not have is `FLP0056`; one that is not a block `FLP0057`; one given twice `FLP0058`; an orientation the master's symmetry does not allow `FLP0059`; a corner off the manufacturing grid `FLP0060`; a design without rows `FLP0061`; an outline outside the core, the box of the rows, `FLP0062`; an outline outside the coordinate range `FLP0063`. Then the macros of the design as they would be after the step, the given ones where given and the others where they are placed, must not overlap (`FLP0064`, the first pair in instance order; outlines that only touch do not overlap). The command adds a corner that is not a whole number of DBU (`FLP0065`), a file that is not the TOML form (`FLP0066`), no source or two (`FLP0067`) and a block component of a DEF without a position (`FLP0068`). A DEF component whose name is no block instance of the design is skipped and counted, unless its master is a block of the library set, which is `FLP0056`: a placed DEF of a whole design holds every cell, and only the macros are taken.

**Orientations from the symmetry.** A macro may take `N` and every orientation that the symmetries of its LEF master reach from `N`: `X` is the mirror about the x axis (`FS`), `Y` the mirror about the y axis (`FN`), `R90` the turn by 90 degrees (`W`) [@lefdef58]. No symmetry allows `N` only, `X Y` adds `FN`, `FS` and `S`, `R90` alone the four turns, `R90` with a mirror all eight. The reference flow's `place_macro` allows `N`, `FN`, `FS` and `S` whatever the symmetry [@openroad-mpl]; we follow the view, so a macro with `SYMMETRY X Y R90` may also turn, and one without symmetry may not mirror.

**Grid.** The corner must be on the manufacturing grid of the technology (LEF `MANUFACTURINGGRID`), the grid the reference macro placer also reports [@openroad-mpl-code]. A library set without a grid has no such check. There is no site or track check: a macro is not row-based, and the macros of the reference flow are not on the site grid either (cva6 below has macros at x = 870.78 um, which is not a multiple of the 0.46 um site).

**The flow around fixed macros.** Nothing else changes: `floorplan.macro_halos` fixes and blocks the halo around each placed macro, `floorplan.tapcells` skips the fixed macros and their halos, the power grid is cut by them, and `place.global` treats fixed blocks as fixed objects (no mixed-size phase runs without a movable block), legalisation and detailed placement keep the cells out of the halos. `tests/it/macro_place.rs` runs the whole chain on a generated sky130 design with two blocks and checks the macros keep their place and orientation and no cell lands on a macro.

**No crate.** The step is a few rectangle tests and one sort; the instance names are looked up in one pass over the instance table and the overlap is a sweep over the outlines sorted by their left edge. No crate gives more than that. The step is serial: it costs the macros it touches, a design has few, and the one pass over the instance table is the size of an edit.

**Corpus experiment.** `bench corpus pnr --macro-def FILE` takes the macro positions of a placed DEF (`floorplan.place_macro` with `def` and `status = "fixed"` right after `floorplan.init`, then `floorplan.macro_halos`), leaves out the mixed-size placement and the halo steps after the legalisation, and runs every other step unchanged. With the DEF that `bench ref-pnr` writes it places our cells around the macros of the reference flow. `--record` is refused with it.

## Evidence

### How the reference flow placed the macros

`bench ref-pnr` runs the macro placer of the reference flow with the platform settings: `rtl_macro_placer` with `-max_num_level 2`, `-min_channel_size "80 80"` (the sky130hd platform value) and `-pin_aware_channels` [@orfs-macro-place]. The placer drops to one level when the design has fewer than 15 macro masters [@openroad-mpl-code]; cva6 has three. Run again on the `2_1_floorplan.odb` of the measured run with the debug print of the clustering on, it reports `num level: 1` (between 1 and 5 macros and 32 500 and 162 500 standard cells per cluster). The clusters follow the logical hierarchy of the netlist, which the link keeps: the root splits into the top modules of the core (`ex_stage_i` with 151 518 cells, `issue_stage_i`, `csr_regfile_i`, `i_frontend` and others), and the cache subsystem, which holds all 18 macros, splits down to one cluster per memory. The two 4 464 um wide data macros end stacked on the bottom edge, the twelve tag macros in columns on the left and right edges and the four 1 116 um macros in the upper half, in `N`, `FN`, `FS` and `S`, none turned.

### Our cells on the macros of the reference flow

The question: how much of the wirelength gap between our flow and the reference flow on cva6 comes from where the macros are, and how much from where the cells are. Inputs: cva6.default on sky130, one netlist (SHA-256 `e6774f01...`, 349 451 cells, 18 macros) for all three placements, from `bench corpus pnr --variant cva6.default --threads 8`; `bench ref-pnr --variant cva6.default --threads 8` on that netlist (`orfs-repair`: ORFS through `3_5_place_dp`, with `repair_design`, no clock tree); `bench corpus pnr --variant cva6.default --threads 8 --macro-def F`, with `F` the design of ORFS after its macro stage `2_2_floorplan_macro` written as DEF (the 18 macro positions and orientations equal those of `orfs-repair`). Our two runs differ only in the macro steps; both have the halo of 2 um and the tap cells of the kit. Our die is 5 440 by 5 443 um and that of ORFS 5 423 by 5 423 um (the reference sizes the core from its own cell area after its netlist edits); the macros of ORFS sit at the same coordinates in ours. Measured 2026-11-08 on one host with 28 cores, other jobs running (load average 25 to 177 during our runs, 67 to 144 during the reference).

Half-perimeter wirelength in DBU (1 000 per um), the measure of `place.check` and `bench place-eval` (a pin at the centre of its shapes' box); R is a placement over `orfs-repair`:

| Placement | After detailed placement | After the second repair | Written DEF, after the clock tree | R at detailed placement |
| --- | --- | --- | --- | --- |
| Our flow, our macros (mixed-size placement) | 45 499 698 910 | 56 958 208 275 | 70 300 144 458 | 1.637 |
| Our flow, macros of ORFS | 28 892 862 348 | 29 905 879 308 | 32 801 263 420 | **1.040** |
| ORFS `orfs-repair` (its repair and detailed placement, no clock tree) | | 27 789 238 268 | | 1 |

At detailed placement, the stage of the wirelength the corpus row records, our flow is 1.637 times ORFS. With the macros of ORFS our cell placement is 1.040 times ORFS: the macro positions account for a factor of 1.57 of the 1.64, and the cell placement for the remaining 4 %. The repair and the clock tree widen the gap on our macros (+25 % from detailed placement to the end of the second repair, +23 % from the clock tree with 6 009 clock buffers) much more than on the macros of ORFS (+3.5 %, +9.7 % with 5 230 clock buffers).

Global routing, our `route.global` (tiles of 6.9 um, `met1` to `met5`) on each written DEF; ours after the clock tree, ORFS without one; wirelength between GCell centres:

| Placement | Overflow (um) | GCell and layer pairs with overflow | Wirelength (um) | Vias | Over ORFS: overflow, wirelength |
| --- | --- | --- | --- | --- | --- |
| Our flow, our macros | 42 329 072 | 864 705 | 73 714 785 | 3 347 475 | 8.47, 2.24 |
| Our flow, macros of ORFS | 5 851 607 | 437 355 | 38 115 197 | 3 338 628 | 1.17, 1.16 |
| ORFS `orfs-repair` | 4 995 892 | 241 146 | 32 967 535 | 2 071 811 | 1, 1 |

Our two runs route in the flow (`groute`), `orfs-repair` with `bench route-eval`; the router stops after 5, 7 and 6 iterations. Part of the wire and the vias of our runs is the clock tree, which `orfs-repair` does not have. The router of the reference flow on `orfs-repair` (`bench route-eval`, its platform layer adjustment, 5 congestion iterations) ends with 850 265 tracks of overflow in 147 054 GCells, 39 469 898 um between GCell centres and 2 556 520 vias; it was not run on our two placements.

The route estimate of `bench place-eval` gives the same order: overflow 42.3e6 um on our macros, 6.78e6 um on the macros of ORFS and 5.51e6 um on `orfs-repair`. With ideal clocks and the wire estimate of the timer, worst slack is -93.8 ns, -45.3 ns and -32.8 ns.

So the macro positions are most of the gap: an automatic macro placer that matches the macros of the reference leaves R, 1.04 at detailed placement on this design, which belongs to the cell placement. The step time of the cell placement fell with the macros fixed: `place.global` (second run) took 165 s instead of 910 s, without the mixed-size phase (load differed between the runs, so this is not a speed measurement).

The views of the macros are those on main when this was measured; the same commands run again on other views (`bench corpus pnr` regenerates them, `bench ref-pnr --variant` reads them from the run, and `--macro-def` takes `orfs-repair.def` of `bench ref-pnr`, whose macros are those of `2_2_floorplan_macro`).

## Revisit when

- An automatic macro placer lands: it writes the same placements, and this step stays the way to give or fix them.
- A view or a flow needs a check this step lacks (pins of a macro on a track, a site grid for macros, a halo given per macro), or a reference changes its rule for orientations.
