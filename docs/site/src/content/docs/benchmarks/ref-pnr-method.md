---
title: OpenROAD place-and-route reference, method
description: The OpenROAD reference flow that floorplans and places a netlist, for the wire-model correlation gate.
sidebar:
  order: 12
---

## Inputs

- **Tool.** OpenROAD, `SC_OPENROAD` (`nix develop .#ref`), run as a process only, never linked. The commit is pinned by `nix/openroad-rev.nix`; the command prints the version that `openroad -version` itself reports, next to that pin.
- **Corpus variants.** `--variant ID --kit sky130|asap7` reads what `cargo xtask bench corpus pnr --variant ID --kit KIT` kept in its variant folder: `netlist.v`, the post-synthesis Verilog its placement steps read, and `flow.sdc`, the SDC its flow read, so both tools place the same netlist under the same constraints. The folder is the newest sweep of the kit that kept a netlist, or `--run-dir DIR`. The top is the manifest's. The floorplan shape is read from the constants of the corpus command (aspect ratio 1, core margin 5 um, utilisation 0.5) and the row site and pin layer from the same kit entry of `bench/reference/synth.toml`, not copied.
- **Designs.** The pinned designs of [pinned designs](/design/frontend-and-synthesis/pinned-designs/): `ibex-small` and `cdc-fifo-gray`. Both design entries of `bench/reference/synth.toml` name `library = "sky130_hd"`, so every pinned design runs on the sky130 kit; the netlist and the SDC are those of `cargo xtask bench ref-synth --design NAME`. An explicit `--netlist`/`--sdc`/`--top` run accepts either kit of `bench/reference/synth.toml` (`sky130` or `asap7`); no pinned design uses ASAP7 today.
- **Kit files.** sky130: the tech LEF and the LEF of every cell the netlist uses (`SC_SKY130_HD`, the same selection `cargo xtask bench timing-correlate` makes for its own OpenROAD leg), one Liberty file (`library.sky130_hd.liberty`). ASAP7: the tech LEF, the one consolidated cell LEF and the five Liberty files of `kit.asap7` (`SC_ASAP7`).
- **Floorplan settings.** Utilisation, default 0.5 (the corpus trial-utilisation convention), aspect ratio 1, core space 2 um, the row site of the kit (`unithd` or `asap7sc7p5t`). `place_pins` needs a horizontal-preferred and a vertical-preferred layer [@openroad-ppl], but the kit data has one `io_layer`. The preferred direction of that layer is read from the tech LEF, and the next routing layer above it, which must have the other direction, is the second: sky130 `met2` is vertical, so `-hor_layers met3 -ver_layers met2`; ASAP7 `M4` is horizontal, so `-hor_layers M4 -ver_layers M5`. A layer that the LEF lacks, or two neighbours of one direction, is an error. Tracks are made on these two layers only (`make_tracks LAYER`): the ASAP7 tech LEF gives `M2` a negative offset that `make_tracks` without a layer refuses (`IFP-0039`). The pinned `OpenROAD` build (commit 6556255d82c707820dd400e9b8cf331b378b735e) refuses the same layer for both directions on sky130 (`[ERROR PPL-0045] Layer met2 preferred direction is not horizontal.`), which is how this pairing was found.

## Command

`cargo xtask bench ref-pnr (--design NAME | --variant ID [--run-dir DIR] | --netlist FILE --sdc FILE --top NAME) [--kit sky130|asap7] [--utilisation FRACTION] [--timeout SECONDS] [--mem-cap-gib GIB]`

The OpenROAD script: `read_lef`, `read_liberty`, `read_verilog` and `link_design` (a netlist, never an already-placed DEF), `read_sdc`, `initialize_floorplan` and `make_tracks` [@openroad-ifp], `place_pins` [@openroad-ppl], `global_placement -skip_io` then `global_placement` [@openroad-gpl] (the same two-call order as `bench def-roundtrip`), `detailed_placement` [@openroad-dpl] (which "performs detailed placement of instances to legal locations after global placement" [@openroad-dpl]: there is no separate legalise command), a report of the cell count and the half-perimeter wirelength in database units after each placement step (a Tcl procedure over the database: bounding box of the pin positions of every signal net with two pins or more; its two values equal the `Final HPWL` and `legalized HPWL` that OpenROAD logs), `write_def`, then the endpoint report tail `bench timing-correlate` also prints (`UNITS`, then one `EP <pin> <slack>` line per timing endpoint, the late slack, worst of rise and fall). OpenROAD's global placement follows RePlAce [@replace19] and its legalisation Abacus [@abacus08]; neither is the algorithm of this project's own `place.global`/`place.legalize`, so a difference between the two is not necessarily an error in either.

No power grid and no routing: the command places only, and reports the endpoint slack of that placement. No repair step runs (`repair_design`, `repair_timing`, `repair_clock_nets`). Every setting is printed with the value used, and "(default)" on a value that was not given on the command line.

The run is under the hidden `bench corpus measure` (its own process, so the reported CPU time and peak memory are exact, not those of the whole command), with a wall time limit (default 1800 s) and a memory cap (default 8 GiB), both printed the same way. Output, under `out/ref-pnr/<design or top>/`: `flow.tcl` (the filled script), `flow.log` (OpenROAD's full output, the exact form `bench timing-correlate`'s `parse_tool` already reads) and `placed.def`.

## Gate

The suite has no gate: it is the reference placement that the wire-model correlation gate (#61, #336) compares our own placement timing against, not a pass or fail test on its own.

## Results

Needs `nix develop .#ref`. `cargo xtask bench ref-synth --design NAME` first for a pinned design, or `cargo xtask bench corpus pnr --variant ID --kit KIT` (in `nix develop .#synth`) for a corpus variant.

| Design | Cells | Endpoints | Worst endpoint slack (ns) | Wall time (s) | Peak RSS (MiB) |
| --- | --- | --- | --- | --- | --- |
| `cdc-fifo-gray` | 306 | 108 | -0.151 (`_390_/D`) | 0.6 | 131 |

No result file is recorded: this table is written by hand from the log of the run, as [Placement on sky130 designs](/benchmarks/placement-sky130/) does for its own suite.

Corpus variant `ibex.minimal` (17259 cells on sky130, 17989 on ASAP7), `cargo xtask bench corpus pnr --variant ibex.minimal --kit KIT --jobs 1 --threads 4` (ASAP7 with `--set wire.layers=9`, because the flow stops at `opt.buffer` with `TIM0403` on the layer `Pad` otherwise), then `cargo xtask bench ref-pnr --variant ibex.minimal --kit KIT`. Same kept netlist and SDC for both tools; utilisation 0.5, aspect ratio 1, core margin 5 um. sc at commit `ead2a54cf` plus the working tree of this change; OpenROAD `6556255d82c707820dd400e9b8cf331b378b735e`. Wall times are from a host with a load average above 20 and are not benchmark figures.

| Kit | Tool | Cells | HPWL after global placement (dbu) | HPWL after detailed placement (dbu) | Endpoints | Wall time (s) |
| --- | --- | --- | --- | --- | --- | --- |
| sky130 | `sc` | 17259 | not in the row | 421373738 | | 14.5 |
| sky130 | OpenROAD | 17259 | 473885308 | 501474085 | 2536 | 11.5 |
| ASAP7 | `sc` | 17989 | not in the row | 54239506 | | 14.2 |
| ASAP7 | OpenROAD | 17989 | 58895374 | 62274553 | 2311 | 5.4 |

The `sc` HPWL is that of `place.detailed` (its own wirelength); OpenROAD's is computed over the same nets from its database after `detailed_placement`. The `sc` row on sky130 also has density overflow 0.099 after global placement. Both tools place on a clock period that is far above the path delays (the corpus SDC is in picoseconds and is read in the nanosecond unit of the sky130 Liberty files), so the sky130 slacks are positive and large (worst 783121.865 ps); on ASAP7 the worst slack of OpenROAD is -3462.819 ps.
