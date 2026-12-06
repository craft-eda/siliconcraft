---
title: Abstract SRAM views
---

## Decision

A flow with no memory macro for its process can still place and time a design: `cargo xtask sram gen` writes a LEF and a Liberty file for a black-box SRAM from a small TOML spec. The files are ordinary views, written as the OpenRAM sky130 macros are [@openram16; @efabless-sram], so `siliconcraft`, OpenSTA and OpenROAD read the same bytes. Area, timing and leakage come from a model fitted to published sky130 OpenRAM macros, and every error bound below is a measured leave-one-out error, stated with the places where the data miss the bound. A view is marked `estimated` in `siliconcraft`'s reports.

There are two profiles. `sky130-openram-v1` is the fitted model below. `asap7-fakeram2-v1` has the rules and sample values of FakeRAM2.0 [@fakeram2], which the asap7 platform of OpenROAD-flow-scripts uses for its macros; its values are not realistic (see [The ASAP7 profile](#the-asap7-profile)).

**The spec.** A TOML file with `[profile] name` and one `[[macro]]` per memory: `name`, `words` (a power of two), `bits`, `ports` (`1rw` or `1rw1r`), `write_mask` (bits per lane, 0 for none) and optionally `mux` (words per array row, a power of two that divides `words`). A `1rw` memory may take `pin_names` (`clk`, `select`, `write_enable`, `addr`, `din`, `dout`, `wmask` when `write_mask` is not 0, `extra_inputs`, and optionally `power` and `ground` in place of `vccd1` and `vssd1`): the pins then have these names in place of `clk0`, `csb0`, `web0`, `addr0`, `din0`, `dout0` and `wmask0`, so the views fit the ports of the instances that the RTL writes (a black box of the corpus, `bench/corpus/pulp-macros.toml`). The views carry no logic function, so the active level of a select or write enable is not in them. An extra input is a pin on the left edge with the input capacitance and no timing arc, for an input the memory does not use, such as a reset. The geometry and the numbers do not change with the names. Unknown keys, a name that is not an identifier, a `mux` that does not divide `words` and a `write_mask` above `bits` are errors. A `write_mask` that does not divide `bits` gives a last lane with the bits that remain (`bits / write_mask` lanes rounded up, the byte enables of a memory whose width is not a whole number of bytes); the OpenRAM macros have whole lanes only. Without `mux` the generator takes the smallest power of two for which the array has at most twice as many rows as columns, and prints that it did. That rule reproduces the array shape in the OpenRAM logs of the three efabless macros (256 x 32 gives 2, 1024 x 8 gives 8, 512 x 32 gives 4). The profile has an envelope: 64 to 4096 words, 2 to 128 bits and 2048 to 65536 stored bits, which is the range of the three efabless macros widened by a factor of four each way (the factor is proposed, not measured; the fit error is known only inside the range of the data). Outside the envelope the generator warns, and past a factor of two it refuses unless `--force`.

**The model** (profile `sky130-openram-v1`, `xtask-stack/data/sram/sky130-openram-v1.toml`, TT 1.8 V 25 C only; other corners and processes need their own profile). With $\mathrm{rows} = \mathrm{words} / \mathrm{mux}$:

| Quantity | Form | Fitted |
|---|---|---|
| Area | $a \cdot \mathrm{words} \cdot \mathrm{bits} + b \cdot \mathrm{bits}$ | a = 17.76 um^2 per bit, b = 1215 um^2 per output bit |
| Height | $c \cdot \mathrm{rows} + d$ | c = 2.051 um per row, d = 133.6 um |
| Width | area over height | |
| Clock to q (smallest load) | $t_0 + t_1 \log_2 \mathrm{words} + t_2 \log_2 \mathrm{bits}$ | 0.1171, 0.02098, 0.01327 ns |
| Load slope | constant | 5.62 ns per pF |
| Setup, hold | constants | 0.103 ns, -0.056 ns |
| Input pin capacitance | constant | 0.00689 pF |
| Leakage | $l \cdot \mathrm{words} \cdot \mathrm{bits}$ | 1.196e-6 mW per bit |
| Minimum period, minimum pulse width | $5.19\, t_{cq}$, half the period | |

The size is snapped up: height to whole rows of the `CORE` site (2.72 um), width to whole sites (0.46 um), both read from the technology LEF. The Liberty `area` is the snapped LEF area. Candidate forms for each quantity are compared by leave-one-out error; among the forms with the allowed number of terms (two for area, height and leakage, three for clock to q) the one with the smallest leave-one-out error is taken, because with seven points a form that only wins in sample overfits (`cargo xtask sram fit` prints the comparison).

**The LEF.** `CLASS BLOCK`, `SYMMETRY X Y R90`, no site. Pins have the OpenRAM names and sides: `din0`, `wmask0` and `dout0` bits on the bottom edge (met4), `csb0`, `web0`, `clk0` and `addr0` on the left (met3), and for `1rw1r` `dout1` on the top and `csb1`, `clk1`, `addr1` on the right. Pins are stubs on the tracks of their layer, 12 um from the corner. The pins of the top and bottom edges are spread in order over the whole edge between the 12 um margins, on every n-th track (at least two tracks apart), as the published macros put them at the pitch of their bit columns; the pins of the left and right edges are two tracks apart. If the bits do not fit on an edge the generator says which edge and how much room is missing. The supplies `vccd1` and `vssd1` are rings on met3 and met4 (`USE POWER` and `USE GROUND`, `SHAPE ABUTMENT`). The stub view of a chip floorplan has one supply strip each on the vertical pin layer, at a quarter and three quarters of the width, two track pitches wide: a strip of half a pitch is narrower than the cut of the via and its enclosures, so no strap of the grid could join it. The header hash covers these geometry choices. The blockages are met1 and met2 over the macro and met3 and met4 inside the rings. The macro carries `PROPERTY sc_abstract "..."`, declared in `PROPERTYDEFINITIONS`, whose text names the profile and the error bounds. OpenRAM splits `addr0` between two edges; here all address bits are on one.

**The Liberty.** Written from the Liberty Reference Manual [@liberty-rm], with only the attributes the views need and no template text of another generator. The library group has `delay_model`, `time_unit`, `capacitive_load_unit`, `leakage_power_unit`, `voltage_unit` (1 V) and `nom_voltage` (the supply of the corner, which `power.report` needs for the switching power of the cells of the library) and the eight threshold attributes, whose values are the thresholds of the efabless tables (50 percent for the input and output, 10 and 90 percent for the slew). The fit reads the input, output and slew thresholds of every source file and refuses sources that differ among themselves, and a source with a `slew_derate_from_library` other than its default 1. The `voltage_map` has the supply of the corner (1.8 V) and ground, because every `pg_pin` needs a `voltage_name` (Reference Manual p209: the attribute is optional only for a level shifter); other attributes that the Reference Manual gives a default are left out, but the voltage unit, which is written next to `nom_voltage`. One `lu_table_template` over the output load (`variable_1 : total_output_net_capacitance`) serves the delay and transition tables, which are flat in the input slew in the efabless data (the reader of the data checks that the three rows are equal), so they have no slew axis. `type` groups give the data, address and mask buses, and each `bus` has one `pin` range with the timing groups. Setup and hold are `scalar` constraints on every input against `clk0` (or `clk1`). Every `dout` bit has a `falling_edge` arc with `cell_rise` equal to `cell_fall`, linear in the load, as the efabless files have, and the clocks have `min_pulse_width` and `minimum_period`. The cell has `area`, `dont_use`, `interface_timing`, `cell_leakage_power` and the two `pg_pin` groups. Internal power, `memory()`, `memory_read` and `memory_write` are not written.

**Determinism.** The output has no time stamp. Numbers are rounded to fixed decimals, sizes and positions are integer database units, and the header holds a hash of the profile and the macro. `cargo xtask sram golden` compares the output for two specs with the files in `xtask-stack/data/sram/golden`; a test does the same in CI.

**Readers and database.**

- The Liberty reader reads `type`, `bus` and `bundle` groups, `bus_naming_style` and the bus pin groups (Reference Manual [@liberty-rm, pp. 21, 91, 129-130, 136-138]). `sc-libbuild` expands each bus member to a pin named by the naming style (`din0[3]`) before the merge with the LEF, so the compiled library has bit pins and the efabless macros' own Liberty files build unmodified. A bus pin group (`pin(din0[7:0])`) overrides the bus defaults for a bit or a range, and timing groups of the bus and of the pin group are both kept. A `bus` without a type (`LB0054`), with an unknown type (`LB0055`) or with a `type` group that contradicts itself or leaves the member numbers undefined (`LB0056`), a bad naming style (`LB0057`), a pin group that names a bit the bus does not have (`LB0058`) and a bundle without members (`LB0059`) are errors. A bus or bundle has at most 4096 members (`LB0061`) and a cell at most 65536 pins after expansion (`LB0062`), so the size of the library never follows a count in the file. With one of `bit_from` and `bit_to` missing, `bit_width` and `downto` (default low to high) give the other; with neither, a width above 1 is `LB0056`, because the reference does not say which numbers the members have.
- The LEF reader keeps the `MACRO PROPERTY` pairs (name and value, in file order) except layout rules (`LEF58_*` and `LEF_CDN_*`, which give `LEF0003` as before), and the macro property `sc_abstract` is the marker. `lib.build` sets `Master::estimated` from it and gives a note per macro (`LB0060`).
- `sc-libbuild` keeps the member order of each bus in the master (`Master::buses`: `bit_from` is the most significant bit, p. 91 of the Reference Manual), and the Verilog loader connects a bus port of a library cell (`.din0(d_q)`) to its bit pins in that order. A cell made from LEF alone takes `din0[n]` from the highest number down, a convention; a width mismatch is `VLG0104`.

**Floorplan and placement.** `floorplan.init` takes `macros = "movable"` or `"fixed"`; without it a block instance is still `FLP0005`. The core area is the cell area plus the block area over the utilisation. `fixed` places the macros along the bottom edge of the core, left to right in instance order on the site grid, in shelves of whole rows, and fixes them (a convention of ours, not a published one); `movable` leaves them to the placer. A block larger than the core, or fixed blocks that do not fit together, is `FLP0016`. An unplaced block instance is a movable macro for `place.global` (mixed-size placement, which needs the height to be whole rows: the generator snaps it); an unplaced pad, cover or ring instance is still `PLC0002`.

**Reports.** `floorplan.init` gives the note `FLP0017` and lists the estimated masters. The timer gives `TIM0707` ("timing through estimated macro views"). `timing.report` puts the line `Estimated macro views: <master> x <count>` into `summary.txt`, and a path through a macro has the line in `paths.txt` and `estimated_macros` in `paths.json`.

## The ASAP7 profile

`asap7-fakeram2-v1` (`xtask-stack/data/sram/asap7-fakeram2-v1.toml`) gives views of the size, pin layout and timing that FakeRAM2.0 gives, written by this generator. The configuration file of the platform opens with `SAMPLE INPUT FILE; VALUES NOT REALISTIC`, and the same holds for the views: the numbers let a flow run, they say nothing about a real ASAP7 memory. The LEF property `sc_abstract` says so, and `siliconcraft` marks the views `estimated`.

**Why a profile and not the tool.** FakeRAM2.0 is a few files of Python with no dependency, so running it is cheap, but its output does not fit: it has no byte write mask and no reset pin, while `tc_sram_blackbox` has `be_i` and `rst_ni`, its pins have their own names, while the corpus binds ports to pins by name, and its Liberty file has a time stamp. Its rules are short (below), so they are in the generator, the same views go to `siliconcraft` and to the reference flow, and a test checks them against the published files.

**The rules** (`utils/area.py`, `utils/create_lef.py`, `utils/class_memory.py` of FakeRAM2.0, BSD-3-Clause), with the values of `flow/platforms/asap7/fakeram.cfg`:

| Quantity | Rule |
|---|---|
| Bit cell | 2 contacted poly pitches (54 nm) by 10 fin pitches (27 nm) |
| Height, width | $1.2 \cdot 270\,\mathrm{nm} \cdot \mathrm{words} / \mathrm{mux}$, $1.2 \cdot 108\,\mathrm{nm} \cdot \mathrm{bits} \cdot \mathrm{mux}$, snapped up to 1400 nm and 190 nm |
| Liberty area | height times width before the snap |
| Signal pins | `M4`, 24 nm wide, on the left edge, read data, write data, address, controls; the largest whole number of 48 nm tracks per pin, the tracks left over between the groups |
| Supply pins | `VDD`, `VSS`: `M4` straps across the macro, 96 nm wide, 384 nm apart in turn |
| Obstructions | `M1` to `M4` over the whole macro |
| Timing | Clock to q 0.218 ns on the rising edge, flat in load; setup and hold 0.05 ns; minimum period 0.157 ns; input capacitance 0.005 pF, clock 0.025 pF; output slew 0.009 ns at 0.005 pF to 0.227 ns at 0.5 pF |
| Leakage | 0.1289 mW per macro |

`mux` is the `banks` of FakeRAM2.0: words per array row. A write mask lane group after the write data and extra inputs after the controls are ours. There is no row or site snap: the macro has the published size, and it is placed on the row and site grid. The views have `pg_pin` groups and bus groups as the sky130 ones have; FakeRAM2.0 writes no `pg_pin`. The Liberty file is in ps and fF, the units of the kit, where FakeRAM2.0 writes ns and pF: the timer refuses libraries that disagree when the constraint file has no `set_units` (`TIM0212`), as the files of the corpus have not.

**Evidence.** A test generates `fakeram_256x128` with the rules and compares it with the published LEF of the platform (`xtask-stack/data/sram/fakeram2/`): size 16.72 by 84.0 um and every pin shape equal, Liberty area 1375.941 um^2. The profile lists the `SIZE` and `banks` of the other published macros with their source (16 rows, from 32 x 46 to 2048 x 128, with the height snap of the configuration file of the macro), and a test gives each of them from the rules. `fakeram7_64x256` is left out: it has an `additional_height` that the views do not model.

**The views of the corpus** (`bench/corpus/pulp-macros.toml`):

| Memory | Words per row | Size um | Source |
|---|---|---|---|
| 256 x 128 | 1 | 16.72 x 84.0 | as published, `fakeram_256x128`, with 16 mask pins and a reset pin more |
| 256 x 45 | 2 | 11.78 x 42.0 | by the rules; two words per row as the published 256 x 32, 256 x 34 and 256 x 64 |
| 512 x 64 | 2 | 16.72 x 84.0 | by the rules; two words per row as 256 x 128 has the same bits at one, and 512 x 128 has four |

## Evidence

**Data.** The three efabless macros are Apache-2.0 files of `efabless/sky130_sram_macros`, pinned by `nix/sky130-sram.nix` (commit `ebfbf5775c8cd433ad38a4d825e46c2275231511`, LEF, TT 1.8 V 25 C Liberty and OpenRAM log of each). Their rows are in the profile with source and licence. The coefficients of area, height, clock to q and leakage were fitted on these three rows and four further rows, all stored in the profile: older OpenRAM macros of the `sky130ram` platform of OpenROAD-flow-scripts (the LEF size, Liberty area, clock-to-q delay at the smallest load and leakage of each). Their words per row are not in the files; they are the smallest power of two with array rows at most twice the columns, the rule that the efabless logs show. Their setup and hold differ from the efabless files, so those and the other constants come from the efabless rows only. The errors below are the largest over all seven points, and `cargo xtask sram fit --check` fits the seven points again and fails if the profile differs. The constants (setup, hold, capacitance, load slope, minimum period) come from the three efabless macros only, which are one OpenRAM release; nothing is known about other releases.

| Macro | Words x bits | Mux | Area um^2 | Clock to q ns | Leakage mW | Min period ns |
|---|---|---|---|---|---|---|
| 32x256 | 256 x 32 | 2 | 190712.55 | 0.339 | 0.009516 | 1.791 |
| 8x1024 | 1024 x 8 | 8 | 203273.238 | 0.363 | 0.009517 | 1.881 |
| 32x512 | 512 x 32 | 4 | 284538.474 | 0.383 | 0.017726 | 1.956 |

**Error of the fit** (relative, percent; in-sample and leave-one-out; seven points for the first four rows, the three efabless macros for the constants). The bounds are set by the project (proposed; no source gives them): 10 percent for timing, 25 for area and for height (the size model) and 20 for leakage.

| Quantity | In-sample max | Leave-one-out max | Bound | Met |
|---|---|---|---|---|
| Area | 23.6 | 26.8 | 25 | no |
| Height | 11.6 | 21.8 | 25 | yes |
| Clock to q | 4.1 | 8.7 | 10 | yes |
| Leakage | 15.7 | 15.8 | 20 | yes |
| Setup, hold, input capacitance | 0 | 0 | 10 | yes |
| Load slope | 0.5 | 0.7 | 10 | yes |
| Minimum period | 1.8 | 2.6 | 10 | yes |

Errors of the efabless macros alone (in-sample / leave-one-out):

| Macro | Area | Height | Clock to q | Leakage |
|---|---|---|---|---|
| 32x256 | -3.3 / -3.4 | -0.3 / -0.4 | 3.6 / 4.3 | 3.0 / 3.1 |
| 8x1024 | -23.6 / -26.8 | -11.3 / -13.1 | 1.0 / 4.0 | 3.0 / 3.1 |
| 32x512 | 15.9 / 22.3 | -4.9 / -5.7 | -2.8 / -3.8 | 10.6 / 12.5 |

**Where the data miss the bounds.**

- Area misses its bound: the leave-one-out error is 26.8 percent against 25, so the generated files say area +-27 percent. The worst point is the 1024 x 8 macro (eight words per row and eight bits per word), which the model makes 24 percent too small; the per-output-bit term cannot follow it. A form with the array rows as a third term has 15.3 percent in sample and 27.2 percent leave-one-out, so more terms do not help with seven points. Area per stored bit in the three efabless macros runs from 17.4 to 24.8 um^2. More calibration sizes are the way to improve it.
- Height is within its bound of 25 percent, but its leave-one-out error is 21.8 percent (at one of the four further rows); the width is area over height, so its error is the sum of two.
- Leakage is within 15.8 percent at worst, inside its bound of 20 percent; only one corner is fitted.
- Clock to q is within its bound of 10 percent, at 8.7 percent leave-one-out. The other timing quantities are constants of one OpenRAM release; they are exact for the three efabless macros and nothing else is known about them.
- The pin sides follow OpenRAM; the pin positions do not (OpenRAM places them from its layout), and the blockages are coarse. Single-port (`1rw`) views are the dual-port fit with the second port left out, with the same area.
- Seven macros fit one corner of one process. Outside the range of the data the errors are not known.

**Checked.** The profile rows equal the numbers read from the pinned files (a test that needs `SC_SKY130_SRAM`, set by `nix develop`, so it runs in CI). The golden views build with `lib.build` into a `Block` master with `estimated` set, the right pin counts and one clock-to-q arc per output bit (a test). The efabless macros' own LEF and Liberty files are read unmodified: `sc-liberty` reads the Liberty files (`crates/sc-liberty/tests/it/sram_macros.rs`), `sc-io` the LEF files, and `sc-libbuild` builds each (`tests/it/sram_macros.rs`, `tests/it/sram.rs`). OpenSTA 3.1.0 reads the generated Liberty file next to the sky130 one and times the netlist with no warning (the demo fails on any), and OpenROAD reads the generated LEF (`cargo xtask sram demo`, not part of CI).

**The demo** (`cargo xtask sram demo`, `nix develop .#ref`): a netlist of 76 flip-flops and one 128 x 32 `1rw` SRAM (419.06 by 266.56 um, 111704.6 um^2, clock to q 0.330 ns) goes through `floorplan.init` with `macros = "movable"`, `place.global` (mixed size), `place.legalize`, `place.detailed`, `place.check` and `timing.report`. The SRAM ends on the row and site grid inside the core, the report marks the estimated view, and the paths through `u_ram/clk0` to `u_ram/dout0[n]` carry the clock-to-q arc. On the same netlist, SDC and Liberty files OpenSTA gives a worst setup slack of 1.5680 ns and `siliconcraft` 1.5574 ns (a difference of 10.6 ps, 0.7 percent of the slack), the same 146 endpoints and a worst hold slack of 0.3479 ns against 0.3509 ns.

**Prior art and crates.** bsg_fakeram [@bsg-fakeram] and FakeRAM2.0 [@fakeram2] (both BSD-3-Clause, Python) write a LEF and a Liberty file from a configuration, but their timing numbers are constants or come from a CACTI run and they model one port only, so they are the rules of the ASAP7 profile and not the sky130 model. A fitted model with a stated error and the OpenRAM pin set and two ports is the point here, and a Python tool would be one more dependency, so the generator is Rust in `xtask-stack`. The fit is least squares on at most three terms and seven points; the normal equations with Gaussian elimination are a few lines (`fit.rs`), and a linear algebra crate would add more than it saves. `toml` and `serde` are already dependencies.

## Revisit when

- OpenRAM runs in nix and gives more calibration sizes (the area bound can then be met or the model changed), or other corners and processes need profiles.
- A characterised ASAP7 memory is published: it replaces the sample values of `asap7-fakeram2-v1`.
- The Liberty reader reads `memory_read`, `memory_write` or internal power, so the views can carry them.
- Macro placement (halos, channels, pin-aware placement) lands: the shelf packing of `fixed` and the stub pins are placeholders for it.
