---
title: Chip floorplan
description: The floorplan of a chip with a pad ring, macros and a core ring on sky130, its data, numbers and checks, on OpenTitan Earl Grey.
---

## Decision

A variant of the rtl-bench corpus that has a row in `bench/corpus/rtl-bench-floorplan.toml` is taken through the synthesis steps and then through the floorplan of a chip: `bench corpus pnr --corpus rtl-bench`. The flow ends with the DEF of the floorplan; global placement and the steps after it are not part of it.

| Step | Command | What it does |
|---|---|---|
| `flatten` | `design.flatten` | One module: the pads, the macros and the cells in the top module |
| `floorplan` | `floorplan.init` | The die and the core of the row, given in microns (`die_um`, `core_um`), macros movable, `pins = "none"` |
| `pin_rules` | `floorplan.pin_rules` | The pad rule file of the row |
| `place_pads` | `floorplan.place_pads` | The 70 signal pads and the supply pads, `require = "clean"` |
| `finish_io` | `floorplan.finish_io` | Corners, fillers, terminals and ring nets |
| `place_macros` | `floorplan.place_macros` | The macros, placer `hier`, halo and channel of the kit ([automatic macro placement](/design/floorplan/automatic-macro-placement/)) |
| `halos` | `floorplan.macro_halos` | The macros fixed with their halo blocked |
| `taps` | `floorplan.tapcells` | The tap cell of the kit |
| `supply`, `pdn_plan`, `pdn` | `floorplan.supply_nets`, `floorplan.pdn_plan`, `floorplan.pdn` | The grid of the kit, the core ring and the pad straps ([power grid](/design/floorplan/power-grid/)) |
| `pdn_check` | `floorplan.pdn_check` | `require = "clean"`, `report` on a chip with macros |
| `pin_check` | `floorplan.pin_check` | `require = "clean"`: the ring against the rules |
| `def` | `io.write_def` | The DEF of the floorplan |

The constraints are read and resolved by the synthesis steps as in `bench corpus synth` (the files of the package and the Tcl variables of the overlay); the diagnostics of the timer on them are kept in the row, `outputs.constraint_codes`.

## Data

The row of Earl Grey on sky130 and the pad rule file `bench/corpus/floorplan/earlgrey-sky130-pads.toml` are corpus data with the reason of each number in the file. The values are our choices; no published source gives them for this benchmark.

**Pads.** 70 signal pads on the four guides in the order of the ports of the top module (18 bottom, 18 right, 17 top, 17 left), spread evenly (`spacing = "even"`); two of them, `FLASH_TEST_VOLT` and `OTP_EXT_VOLT`, are the analog pad `sky130_ef_io__analog_pad`, which its files give no role (`io_pad_cell` of the rule file names its outer pin `P_PAD` and its supply pins, [pin rules](/formats/pin-rules/)). 32 supply pads: two core pairs (`VCCD`, `VSSD`) and two I/O pairs (`VDDIO`, `VSSIO`) on each side, so every side of the core ring is fed by two pairs, and an I/O pair serves about nine signal pads. A pair follows a pad (`after`): four signal pads, a core pair, four signal pads, an I/O pair, four signal pads, a core pair, four signal pads, an I/O pair and the rest of the pads. The ring nets `VCCD`, `VSSD`, `VDDIO` and `VSSIO` are on the chip nets `VPWR`, `VGND`, `VDDIO` and `VSSIO`.

**Die and core.** The cells of the synthesised netlist have 9.98 mm2 (9 982 745 um2) and the 18 macro instances (14 stub views of `rtl-bench-macros.toml`) 33.88 mm2 (33 876 929 um2): 43.86 mm2. At a utilisation of 0.6 the core is 73.1 mm2: 8550.02 by 8548.96 um from (231.38, 231.20) um. 0.6 is our choice; the largest macro, a RAM stub, is 4.77 mm square, and the placer needs room beside it for the channels of 80 um. The core starts one pad depth and a gap from the die edge: the deepest pad, the GPIO pad, is 210.965 um, the gap to the first band of the ring 20 um, and the corner is rounded up to whole sites (0.46 um) and rows (2.72 um): 231.38 um on x (503 sites) and 231.20 um on y (85 rows). The die is 9013 by 9012 um: the whole micron makes the length of every guide a whole number of microns, which the fill of the ring by slices of 1 um needs (`FLP0104` with a die of 9012.78 um).

**Grid.** The default plan of the kit (follow pins on `met1`, straps on `met4` and `met5`) plus the core ring on `met4` (left and right sides) and `met5` (bottom and top) with bands of 2 um, 1 um between the nets and 3 um from the core, and pad straps of 2 um on `met3`. The ring is outside the core, so a macro near the core edge cannot cut it.

## Evidence

Run on the NAS, `bench corpus pnr --corpus rtl-bench --variant opentitan.earlgrey` on sky130, 20 threads, on a loaded shared host.

| Step | Wall s | CPU s | Peak MiB |
|---|---|---|---|
| synthesis steps (`load` to `verilog`, 17 steps; `buffer` 806.7 / 1782.5 / 12 101, `check` 616.0 / 683.4) | 2 046.2 | 3 296.0 | 12 101 |
| `flatten` | 11.4 | 9.3 | 1 742 |
| `floorplan` | 8.3 | 6.5 | 2 109 |
| `pin_rules` | 6.8 | 4.6 | 2 106 |
| `place_pads` | 7.5 | 4.7 | 2 107 |
| `finish_io` | 6.4 | 4.7 | 2 108 |
| `place_macros` | 8.4 | 16.3 | 2 109 |
| `halos` | 4.7 | 4.3 | 2 111 |
| `taps` | 5.5 | 4.9 | 2 111 |
| `supply` | 6.7 | 4.6 | 2 196 |
| `pdn_plan` | 7.4 | 6.6 | 2 197 |
| `pdn` | 12.7 | 22.3 | 3 034 |
| `pdn_check` | 101.1 | 324.7 | 7 407 |
| `pin_check` | 8.4 | 7.8 | 2 450 |
| `def` | 13.5 | 13.1 | 4 078 |
| whole flow | 2 255.0 | 3 730.4 | 12 101 |

The load average of the host was 27 at the start and 38 at the end; the times are those of a shared host. The netlist has 1 159 961 cells.

- **Floorplan.** 3143 rows of 18587 sites, a built utilisation of 0.6000 (cells 9 982 745 um2 and 18 macros 33 876 929 um2 over a core of 73 093 779 um2), 70 pads outside the core.
- **Pads.** `place_pads` placed 70 signal pads and made 32 supply pads; `finish_io` made 4 corners, 1497 fillers and 70 terminals and stored 10 rails in one run. `pin_check` with `require = "clean"` has no violation over 70 ports and 1603 I/O cells.
- **Macros.** `hier` places the 18 macros (14 clusters, 16 macro tiles).
- **Grid.** 3144 rail segments, the core ring (8 bands and 8 corner vias, two nets on two layers), 773 vertical and 628 horizontal straps, 32 pad straps with 48 vias, 3 168 568 vias in all. `pdn_check` reports 1 046 376 pins and none unreached, 1 189 706 crossings with 36 without a via, 138 blocked, no floating shape, 16 of 16 core supply pads reached, 32 of 32 pad straps on a pad pin and on the ring, 2 rings closed and in one piece, and 6 shorts. The 36 crossings are the rails beside macros: they overlap a strap by 1.6 um, too little for a cut (note `FLP0042` of `floorplan.pdn`). The 6 shorts are ends of a strap on `met4` that touch a macro pin of the other net, where no pattern connects the macro pins; the 36 macro pins are not checked.
- **Constraints.** The diagnostics of the timer on the constraint files of the package, in the row (`outputs.constraint_codes`): `TIM0103` none, `TIM0505` 263 endpoints, `TIM0253` 246, `TIM0256` 3, `TIM0240` 103.
- **Scale.** `floorplan.pdn_check` took more than 36 000 CPU s before the batch of shapes added to the engine of the short check was visited before it was indexed (`Engine::edit_rects`: the visit of each of the millions of shapes of the net looked at all the shapes added before it); it takes 325 CPU s now.

## What would change it

- A published count of supply pads for the ring, or a pad current budget, would replace the choice of the pairs.
- A macro connection pattern for the grid would turn the macro rows of the check from a report into a requirement.
- Another kit needs its own row and rule file; the flow reads sky130 only.
