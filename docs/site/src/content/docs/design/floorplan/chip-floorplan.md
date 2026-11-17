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
| `pdn_check` | `floorplan.pdn_check` | `require = "clean"` |
| `pin_check` | `floorplan.pin_check` | `require = "clean"`: the ring against the rules |
| `def` | `io.write_def` | The DEF of the floorplan |

The constraints are read and resolved by the synthesis steps as in `bench corpus synth` (the files of the package and the Tcl variables of the overlay); the diagnostics of the timer on them are kept in the row, `outputs.constraint_codes`.

## Data

The row of Earl Grey on sky130 and the pad rule file `bench/corpus/floorplan/earlgrey-sky130-pads.toml` are corpus data with the reason of each number in the file. The values are our choices; no published source gives them for this benchmark.

**Pads.** 70 signal pads on the four guides in the order of the ports of the top module (18 bottom, 18 right, 17 top, 17 left), spread evenly (`spacing = "even"`); two of them, `FLASH_TEST_VOLT` and `OTP_EXT_VOLT`, are the analog pad `sky130_ef_io__analog_pad`, which its files give no role (`io_pad_cell` of the rule file names its outer pin `P_PAD` and its supply pins, [pin rules](/formats/pin-rules/)). 32 supply pads: two core pairs (`VCCD`, `VSSD`) and two I/O pairs (`VDDIO`, `VSSIO`) on each side, so every side of the core ring is fed by two pairs, and an I/O pair serves about nine signal pads. A pair follows a pad (`after`): four signal pads, a core pair, four signal pads, an I/O pair, four signal pads, a core pair, four signal pads, an I/O pair and the rest of the pads. The ring nets `VCCD`, `VSSD`, `VDDIO` and `VSSIO` are on the chip nets `VPWR`, `VGND`, `VDDIO` and `VSSIO`.

**Die and core.** The cells of the synthesised netlist have 9.98 mm2 (9 982 745 um2) and the 18 macro instances (14 stub views of `rtl-bench-macros.toml`) 33.88 mm2 (33 876 929 um2): 43.86 mm2. At a utilisation of 0.6 the core is 73.1 mm2: 8550.02 by 8548.96 um from (231.38, 231.20) um. 0.6 is our choice; the largest macro, a RAM stub, is 4.77 mm square, and the placer needs room beside it for the channels of 80 um. The core starts one pad depth and a gap from the die edge: the deepest pad, the GPIO pad, is 210.965 um, the gap to the first band of the ring 20 um, and the corner is rounded up to whole sites (0.46 um) and rows (2.72 um): 231.38 um on x (503 sites) and 231.20 um on y (85 rows). The die is 9013 by 9012 um: the whole micron makes the length of every guide a whole number of microns, which the fill of the ring by slices of 1 um needs (`FLP0104` with a die of 9012.78 um).

**Grid.** The default plan of the `pdn` knobs (follow pins on `met1`, straps on `met4` and `met5`) plus the core ring on `met4` (left and right sides) and `met5` (bottom and top) with bands of 2 um, 1 um between the nets and 3 um from the core, and pad straps of 2 um on `met3`, and for a chip with macros the `macro_pins` pattern, which makes each supply pin shape of a macro special wiring of its net so that the straps above it get via stacks to it ([power grid](/design/floorplan/power-grid/)). The ring is outside the core, so a macro near the core edge cannot cut it.

## Evidence

Run on the NAS, `bench corpus pnr --corpus rtl-bench --variant opentitan.earlgrey` on sky130, 20 threads, on a loaded shared host.

| Step | Wall s | CPU s | Peak MiB |
|---|---|---|---|
| synthesis steps (`load` to `verilog`, 17 steps; `buffer` 469.2 / 1322.5 / 12 101, `check` 350.5 / 393.0) | 1 107.7 | 2 221.4 | 12 101 |
| `flatten` | 7.8 | 7.3 | 1 743 |
| `floorplan` | 5.1 | 4.4 | 2 108 |
| `pin_rules` | 5.0 | 4.4 | 2 109 |
| `place_pads` | 4.8 | 4.4 | 2 109 |
| `finish_io` | 5.1 | 4.4 | 2 109 |
| `place_macros` | 6.6 | 14.0 | 2 111 |
| `halos` | 4.7 | 4.3 | 2 111 |
| `taps` | 5.2 | 4.8 | 2 111 |
| `supply` | 5.4 | 4.4 | 2 196 |
| `pdn_plan` | 4.9 | 4.3 | 2 197 |
| `pdn` | 9.9 | 15.1 | 3 000 |
| `pdn_check` | 58.2 | 188.5 | 4 682 |
| `pin_check` | 6.1 | 5.7 | 2 450 |
| `def` | 10.8 | 10.6 | 4 081 |
| whole flow | 1 247.3 | 2 498.0 | 12 101 |

The load average of the host was 13 at the start and 9 at the end; the times are those of a shared host. The netlist has 1 159 951 cells.

- **Floorplan.** 3143 rows of 18587 sites, a built utilisation of 0.6000 (cells 9 982 689 um2 and 18 macros 33 876 929 um2 over a core of 73 093 779 um2), 70 pads outside the core.
- **Pads.** `place_pads` placed 70 signal pads and made 32 supply pads; `finish_io` made 4 corners, 1497 fillers and 70 terminals and stored 10 rails in one run. `pin_check` with `require = "clean"` has no violation over 70 ports and 1603 I/O cells.
- **Macros.** `hier` places the 18 macros (14 clusters, 16 macro tiles).
- **Grid.** 3144 rail segments, the core ring (8 bands and 8 corner vias, two nets on two layers), 776 vertical and 628 horizontal straps, 32 pad straps with 48 vias, 36 macro pin shapes with 8 992 vias to the straps, 3 177 461 vias in all. Straps and rails stop the smallest spacing of the layer (its smallest `SPACING` or `SPACINGTABLE` value) from a macro pin or shape. `pdn_check` with `require = "clean"` reports 1 046 412 pins, 36 of them macro pins, and none unreached, 1 192 773 crossings with none missing a via (296 are within the reach of a macro pin of another net and get none), no floating shape, 16 of 16 core supply pads reached, 32 of 32 pad straps on a pad pin and on the ring, 2 rings closed and in one piece, and no short.
- **Constraints.** The diagnostics of the timer on the constraint files of the package, in the row (`outputs.constraint_codes`): `TIM0103` none, `TIM0505` 263 endpoints, `TIM0253` 246, `TIM0256` 3, `TIM0240` 103.
- **Scale.** `floorplan.pdn_check` takes 189 CPU s on 1 046 412 pins and 3 177 461 vias, peak 4.7 GiB; its short check adds the shapes of a window to the engine in one batch (`Engine::edit_rects`).

## What would change it

- A published count of supply pads for the ring, or a pad current budget, would replace the choice of the pairs.
- Another kit needs its own row and rule file; the flow reads sky130 only.
