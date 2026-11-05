---
title: OpenROAD place-and-route reference, method
description: The OpenROAD reference flow that floorplans and places a netlist, for the wire-model correlation gate.
sidebar:
  order: 12
---

## Inputs

- **Tool.** OpenROAD, `SC_OPENROAD` (`nix develop .#ref`), run as a process only, never linked. The commit is pinned by `nix/openroad-rev.nix`; the command prints the version that `openroad -version` itself reports, next to that pin.
- **Designs.** The pinned designs of [pinned designs](/design/frontend-and-synthesis/pinned-designs/): `ibex-small` and `cdc-fifo-gray`. Both design entries of `bench/reference/synth.toml` name `library = "sky130_hd"`, so every pinned design runs on the sky130 kit; the netlist and the SDC are those of `cargo xtask bench ref-synth --design NAME`. An explicit `--netlist`/`--sdc`/`--top` run accepts either kit of `bench/reference/synth.toml` (`sky130` or `asap7`); no pinned design uses ASAP7 today.
- **Kit files.** sky130: the tech LEF and the LEF of every cell the netlist uses (`SC_SKY130_HD`, the same selection `cargo xtask bench timing-correlate` makes for its own OpenROAD leg), one Liberty file (`library.sky130_hd.liberty`). ASAP7: the tech LEF, the one consolidated cell LEF and the five Liberty files of `kit.asap7` (`SC_ASAP7`).
- **Floorplan settings.** Utilisation, default 0.5 (the corpus trial-utilisation convention), aspect ratio 1, core space 2 um, the row site of the kit (`unithd` or `asap7sc7p5t`). `place_pins` needs a horizontal-preferred and a vertical-preferred layer [@openroad-ppl], but the kit data has one `io_layer`; the command uses it as `-ver_layers` and the metal layer one above it as `-hor_layers` (`met2`/`met3` for sky130, the exact pair `bench def-roundtrip` already uses; `M4`/`M5` for ASAP7, not run against a real ASAP7 netlist). The pinned `OpenROAD` build (commit 6556255d82c707820dd400e9b8cf331b378b735e) refuses the same layer for both directions on sky130 (`[ERROR PPL-0045] Layer met2 preferred direction is not horizontal.`), which is how this pairing was found.

## Command

`cargo xtask bench ref-pnr (--design NAME | --netlist FILE --sdc FILE --top NAME) [--kit sky130|asap7] [--utilisation FRACTION] [--timeout SECONDS] [--mem-cap-gib GIB]`

The OpenROAD script: `read_lef`, `read_liberty`, `read_verilog` and `link_design` (a netlist, never an already-placed DEF), `read_sdc`, `initialize_floorplan` and `make_tracks` [@openroad-ifp], `place_pins` [@openroad-ppl], `global_placement -skip_io` then `global_placement` [@openroad-gpl] (the same two-call order as `bench def-roundtrip`), `detailed_placement` [@openroad-dpl] (which "performs detailed placement of instances to legal locations after global placement" [@openroad-dpl]: there is no separate legalise command), `write_def`, then the endpoint report tail `bench timing-correlate` also prints (`UNITS`, then one `EP <pin> <slack>` line per timing endpoint, the late slack, worst of rise and fall). OpenROAD's global placement follows RePlAce [@replace19] and its legalisation Abacus [@abacus08]; neither is the algorithm of this project's own `place.global`/`place.legalize`, so a difference between the two is not necessarily an error in either.

No power grid and no routing: the command places only, and reports the endpoint slack of that placement. No repair step runs (`repair_design`, `repair_timing`, `repair_clock_nets`). Every setting is printed with the value used, and "(default)" on a value that was not given on the command line.

The run is under the hidden `bench corpus measure` (its own process, so the reported CPU time and peak memory are exact, not those of the whole command), with a wall time limit (default 1800 s) and a memory cap (default 8 GiB), both printed the same way. Output, under `out/ref-pnr/<design or top>/`: `flow.tcl` (the filled script), `flow.log` (OpenROAD's full output, the exact form `bench timing-correlate`'s `parse_tool` already reads) and `placed.def`.

## Gate

The suite has no gate: it is the reference placement that the wire-model correlation gate (#61, #336) compares our own placement timing against, not a pass or fail test on its own. It replaces the ad hoc Tcl script of the X-TRIAL experiment (#407).

## Results

Needs `nix develop .#ref`. `cargo xtask bench ref-synth --design NAME` first, for the netlist.

| Design | Cells | Endpoints | Worst endpoint slack (ns) | Wall time (s) | Peak RSS (MiB) |
| --- | --- | --- | --- | --- | --- |
| `cdc-fifo-gray` | 306 | 108 | -0.151 (`_390_/D`) | 0.6 | 131 |

No result file is recorded: this table is written by hand from the log of the run, as [Placement on sky130 designs](/benchmarks/placement-sky130/) does for its own suite.
