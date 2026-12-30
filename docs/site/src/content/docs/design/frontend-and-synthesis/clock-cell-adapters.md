---
title: Clock cell adapters
description: The clock cell wrappers of the corpus designs (clock AND, OR, XOR, buffer, inverter, multiplexer and gate) as instances of library cells, the module of each adapter, how each is proved equal to its upstream module and what it does to area and timing.
---

## Decision

The generic clock cell wrappers of the corpus designs are replaced, for each kit, by adapters that build each wrapper from library cells of the kit. The netlist of a variant keeps one instance of the cell for each wrapper instance, and the mapper does not see the clock logic. A clock multiplexer read as `sel ? a : b` is ordinary logic to the mapper: it maps it to any gates, as it does for a data multiplexer. A clock gate in the form of a latch and an AND is taken as a library clock gate when the latch and the AND have the shape that [Technology mapping](/design/frontend-and-synthesis/technology-mapping/) describes; that is the only wrapper whose result was a cell before.

The adapters are rows of `[[replace]]` in `bench/corpus/rtl-bench-overlay.toml` (see [Corpus and harness](/benchmarks/corpus-method/)). The upstream sources stay unmodified in the package and their SHA-256 is checked at every run. The function, the parameters and the ports of each module are those of the upstream module, including the active high test enable of the gates, the parameters that have no function in the generic model (`IS_FUNCTIONAL`, `NoFpgaBufG` and the like), and the scan bypass of the clock inverter of the lowRISC primitives.

## Which wrappers

The wrappers come from a search of the sources that each variant reads (the file list of the variant, not the package). Each row lists the modules of the source it replaces.

| Source | Modules | Variants |
|---|---|---|
| `tc_clk.sv` of tech_cells_generic | `tc_clk_and2`, `tc_clk_or2`, `tc_clk_xor2`, `tc_clk_buffer`, `tc_clk_inverter`, `tc_clk_mux2`, `tc_clk_gating` | ara, cheshire, ita, mempool (three), occamy (two), opope, redmule, serial_link, snitch_cluster (four), spatz, spi_host |
| `prim_generic_clock_{buf,gating,mux2,inv}.sv` of OpenTitan | one module each | opentitan.earlgrey |
| `prim_clock_gating.sv`, `prim_clock_mux2.sv` of the generic primitives of Ibex | one module each | ibex.minimal, ibex.full |
| `caliptra_prim_generic_clock_{mux2,inv}.sv` | one module each | caliptra.core |
| `cv32e40p_sim_clock_gate.sv` | `cv32e40p_clock_gate` | cv32e40p.default |

The deprecated `cluster_clk_cells.sv` and `pulp_clk_cells.sv` of tech_cells_generic instantiate the `tc_clk_*` modules, so the rows of `tc_clk.sv` cover them. The abstract modules of OpenTitan (`prim_clock_*` of `lowrisc_prim_abstract_clock_*_0`) instantiate the `prim_generic_clock_*` modules, so the rows replace the generic ones and the names above them, such as the instance `i_dft_tck_mux`, stay. `tc_clk_delay` is defined under `ifndef SYNTHESIS` and is not compiled.

Gates and multiplexers that are design logic stay as they are: the latch based gates of the Chipyard designs (`EICG_wrapper`, `TileClockGater`), `ClockGate` of XiangShan, `NV_CLK_gate_power`, `clockgate` of CORE-V Wally, `VX_clockgate`, `gated_clk_cell` of the OpenE906 and OpenC910 sources (the package already has kit views of the C910 one), `clk_gate` of Caliptra, the glitch free multiplexer and the clock dividers of common_cells, and `gfr_clk_mux2` and `prim_clock_gating_sync` of OpenTitan.

## Cells

| Wrapper | sky130 | ASAP7 |
|---|---|---|
| AND | `and2_1` | `AND2x2` |
| OR | `or2_1` | `OR2x2` |
| XOR | `xor2_1` | `XOR2x1` |
| buffer | `clkbuf_2` | `BUFx2` |
| inverter | `clkinv_1` | `INVx2` |
| multiplexer | `mux2_1` | `AO22x1` and `INVx1` |
| gate | `sdlclkp_1` | `ICGx1` |

The gate cells have the test enable as a pin (`SCE` and `SE`): the latch holds `en | test_en` while the clock is low, so the active high test enable of the wrappers is the pin itself. ASAP7 has no multiplexer cell. The adapter builds the clock multiplexer from an AND-OR cell, which takes both clocks each with its select, and an inverter for the select of the first clock. That is two cells of the library, not a cell that the library lacks. The inverter of the clock inverter is `INVx2`, so that one adapter file never declares the same cell as the multiplexer adapter of the same variant (a module is declared once).

The sizes are the smallest that suit a clock: the flow sizes the cells where it already sizes clock cells.

## Mechanism

A row of `[[replace]]` has `modules`, the modules of one upstream source that the adapter builds from cells. The adapter replaces the source as a whole, so it defines every module of the source: the modules of the row from cells, and a module that the row does not name as the source has it. The run checks it before the sources are read: with the defines of the variant (and `SYNTHESIS`, which the frontend defines when the variant does not) it reads the module names of the upstream source and of the adapter from their text, and the adapter must define each module of the source once, each cell of `cells` once, and nothing else. A module that is lost, defined twice or extra is an error that names it. A row has no `liberty` or `lef` for cells of the standard cell library of the kit; the cells are bound as black boxes to the library cell of the same name.

## Equivalence

Each adapter module is proved equal to its upstream module by `equiv.netlist`: the adapter is elaborated with its cells as black boxes, synthesised without buffering and written as a netlist; the upstream module is read as the RTL of a second run; the checker compares the two with the Liberty files of the kit. All modules are proved on both kits, with each value of `HasScanMode` for the two inverters:

| Module | Clock mode | Verdict |
|---|---|---|
| `tc_clk_and2`, `tc_clk_or2`, `tc_clk_xor2`, `tc_clk_mux2`, `tc_clk_buffer`, `tc_clk_inverter` | `none` | equivalent, 1 of 1 output bit proved |
| `tc_clk_gating`, `prim_generic_clock_gating`, `prim_clock_gating` (Ibex), `cv32e40p_clock_gate` | the clock port, rising edge | equivalent |
| `prim_generic_clock_buf`, `prim_generic_clock_mux2`, `prim_clock_mux2` (Ibex), `caliptra_prim_generic_clock_mux2` | `none` | equivalent |
| `prim_generic_clock_inv`, `caliptra_prim_generic_clock_inv`, `HasScanMode` 0 and 1 | `none` | equivalent |

A gate needs the clock named in `equiv.clock`, as the checker refuses a design with latches and the clock `none` (`EQV0315`). A change of the adapter that breaks the function is seen: an adapter of `tc_clk_mux2` with the two data inputs swapped, and one of `tc_clk_gating` without the test enable, give `different` (`EQV0002`) on sky130.

## What the mapper does with a clock multiplexer

A clock multiplexer that is read as `sel ? a : b` is logic of the Bit IR like any other. The mapper covers it by area, the optimiser may fold it, and its name stays only as the prefix of the names of the gates it becomes. The netlists of the generic wrappers show three results:

| Design, kit | Wrapper | Mapped to |
|---|---|---|
| cheshire.default, sky130 | `i_dft_tck_mux` (the TAP clock and its inverse, selected by `test_mode_i`) | one `xor2_1` of `test_mode_i` and `jtag_tck_i`; the inverter `i_tck_inv` is gone |
| serial_link.default, sky130 | eight `i_ddr_mux` (data selected by the clock) | eight `mux2_1` |
| serial_link.default, ASAP7 | the same eight | eight `AND2x2` and eight `AO21x1` |

A clock gate in the form of a latch and an AND is taken as a library gate (`sdlclkp_1` for the RTL gate of `cv32e40p` and Ibex on sky130), as the page on technology mapping says. A clock buffer is a wire and disappears. The adapters replace all of these by the instances of the table above; the instance names are the hierarchical names of the wrapper instances (`.../i_dft_tck_mux/i_cell`).

## Result

The same variants run back to back with the rows of the clock cells (after) and without them (before), on one host with a load average of 10 to 50, `bench corpus pnr --threads 6`, to `cts` (cv32e40p.default and ibex.minimal on sky130) or to `synth` (the others; ASAP7 with the stage budgets of the sky130 default, as the budget file has no ASAP7 rows). Cells and area are the written netlist of the flow, the slack is the worst setup slack after the clock tree (`timing_cts`) or at the end of the timing remap (`remap`, a step model).

| Variant | Kit | Cells before, after | Area before, after (um2) | Setup slack before, after (ps) |
|---|---|---|---|---|
| cv32e40p.default (one gate) | sky130, cts | 14887, 14804 | 139013, 138722 | 479, 989 |
| ibex.minimal (one gate) | sky130, cts | 9825, 9861 | 98077, 98287 | 33, 20 |
| cheshire.default (mux, inverter) | sky130, synth | 469095, 469905 | 34522724, 34524114 | 21881, 22781 |
| serial_link.default (mux, inverter) | sky130, synth | 5908, 5926 | 81120, 81093 | 817, 817 |
| spi_host.default (no instance) | sky130, synth | 11360, 11360 | 147267, 147267 | 1633, 1633 |
| cv32e40p.default | ASAP7, synth | 18676, 18204 | 2562, 2510 | -358, -391 |
| ibex.minimal | ASAP7, synth | 11275, 11322 | 1720, 1711 | -486, -541 |
| serial_link.default | ASAP7, synth | 6416, 6439 | 1301, 1303 | -152, -152 |
| spi_host.default | ASAP7, synth | 12149, 12149 | 2366, 2366 | -783, -783 |

`spi_host.default` reads the wrappers and instantiates none, so its netlist is the same. The other differences come from the cells (a gate or a multiplexer that the mapper no longer sees as logic) and from the changed course of the optimisation after it; none is a loss of more than 0.3 % of the area on sky130, and the ASAP7 slack of the step model is 33 and 55 ps lower on the two cores. The netlist keeps the instances: serial_link has eight `mux2_1` and one `clkinv_1` on sky130 and eight `AO22x1` with eight `INVx1` and one `INVx2` on ASAP7; cheshire has nine `mux2_1` and two `clkinv_1`; the clock gates of cv32e40p and Ibex are the same cell as before (71 and 65 clock gates), with the instance named `.../i_cell` in place of `.../clk_en_reg`.

## Checks with the instances

| Check | Result |
|---|---|
| Clock gating stage (cheshire, sky130) | The ungated classes are the same (`falling_edge` 8, `clock_not_traced` 18): the clock is traced through the instances. 2501 gates in place of 2474, because the optimisation differs |
| Scan rule check, `dft.check` (cheshire, cv32e40p, Ibex, before the scan insertion) | The same codes and counts of classes; the flops with an uncontrollable clock grow with the gated bits (87448 and 87966 on cheshire, which has no scan enable). The RTL gate of cv32e40p and Ibex is counted as open in shift, with its test pin, as before |
| Timing, constraint resolution | The constraint files of cheshire, Ibex, cv32e40p, serial_link and spi_host name ports only, so no name inside an old module is lost. The two differences in the timing notes of cheshire are the next two rows |
| `TIM0514` | The select of a clock multiplexer is a gating pin of a cell that is not a clock gate, so its gating check is not done; it is listed, as for any plain gate |
| `TIM0274` on cheshire (sky130) | The clock `jtag_tck` stops at the pin `A1` of `i_dft_tck_mux`, the input for the test mode. The constraints hold `test_mode_i` at 0 (`set_case_analysis`), so the arc from this pin is disabled and leads nowhere. The registers get the clock through the other input, and the counts of endpoints are as before |
| `RTL0268` | One warning for each cell of an adapter that the elaborated design does not instantiate (cheshire: `and2_1`, `clkbuf_2`, `or2_1`) |

## Not covered

The rows of `opentitan.earlgrey` and `caliptra.core` have the hash, module and port checks and the proofs of each module, and no run of the flow, as the designs are above the size of the runs here. The constraint file of Earl Grey names pins inside the clock cells of its own `ast` (for example `u_clkgate/Q`), which no row replaces, and none of the wrappers above. The design specific gates and multiplexers listed above are not replaced. ASAP7 on cheshire does not load: the stub views of its memories have a layer list that differs from the library (`DB0203`), with and without the rows.

## What would change it

A library that has a multiplexer cell for ASAP7 would make the multiplexer one cell there. The remaining design specific gates are rows of the same kind. A gap in the checker for clock logic that this method skirts (it checks single modules, each with a clock port as an input) would be a check of a netlist with the adapters in place.
