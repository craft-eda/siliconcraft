---
title: OpenROAD place-and-route reference, method
description: The OpenROAD reference flow that floorplans and places a netlist, for the wire-model correlation gate.
sidebar:
  order: 12
---

## Inputs

- **Tool.** OpenROAD, `SC_OPENROAD` (`nix develop .#ref`), run as a process only, never linked. The commit is pinned by `nix/openroad-rev.nix`; the command prints the version that `openroad -version` itself reports, next to that pin.
- **Corpus variants.** `--variant ID --kit sky130|asap7` reads what `cargo xtask bench corpus pnr --variant ID --kit KIT` kept in its variant folder: `netlist.v`, the post-synthesis Verilog its placement steps read, and `flow.sdc`, the SDC its flow read, so both tools place the same netlist under the same constraints. The folder is the newest sweep of the kit that kept a netlist, or `--run-dir DIR`. The top is the manifest's. The floorplan settings (utilisation, aspect ratio, core margin, row site, I/O pin layer) are read from `floorplan.json`, which the corpus run writes into the same folder from the values it gave `floorplan.init`, so both tools get the same shape by construction; a missing file, a `--utilisation` option, or a `floorplan.*` knob among the run's `--set` arguments is refused. `placed.def` in that folder is the placement the corpus run wrote (`io.write_def` after `place.check`).
- **Designs.** The pinned designs of [pinned designs](/design/frontend-and-synthesis/pinned-designs/): `ibex-small` and `cdc-fifo-gray`. Both design entries of `bench/reference/synth.toml` name `library = "sky130_hd"`, so every pinned design runs on the sky130 kit; the netlist and the SDC are those of `cargo xtask bench ref-synth --design NAME`. An explicit `--netlist`/`--sdc`/`--top` run accepts either kit of `bench/reference/synth.toml` (`sky130` or `asap7`); no pinned design uses ASAP7 today.
- **Kit files.** sky130: the tech LEF and the LEF of every cell the netlist uses (`SC_SKY130_HD`, the same selection `cargo xtask bench timing-correlate` makes for its own OpenROAD leg), one Liberty file (`library.sky130_hd.liberty`). ASAP7: the tech LEF, the one consolidated cell LEF and the five Liberty files of `kit.asap7` (`SC_ASAP7`).
- **Floorplan settings.** Utilisation, default 0.5 (the corpus trial-utilisation convention), aspect ratio 1, core space 2 um, the row site of the kit (`unithd` or `asap7sc7p5t`). `place_pins` needs a horizontal-preferred and a vertical-preferred layer [@openroad-ppl], but the kit data has one `io_layer`. The preferred direction of that layer is read from the tech LEF, and the next routing layer above it, which must have the other direction, is the second: sky130 `met2` is vertical, so `-hor_layers met3 -ver_layers met2`; ASAP7 `M4` is horizontal, so `-hor_layers M4 -ver_layers M5`. A layer that the LEF lacks, or two neighbours of one direction, is an error. Tracks are made on these two layers only (`make_tracks LAYER`): the ASAP7 tech LEF gives `M2` a negative offset that `make_tracks` without a layer refuses (`IFP-0039`). This is a limit of the reference run, not of the LEF, which is read unmodified; placement does not use the tracks of other layers. The pinned `OpenROAD` build (commit 6556255d82c707820dd400e9b8cf331b378b735e) refuses the same layer for both directions on sky130 (`[ERROR PPL-0045] Layer met2 preferred direction is not horizontal.`).

## Command

`cargo xtask bench ref-pnr (--design NAME | --variant ID [--run-dir DIR] | --netlist FILE --sdc FILE --top NAME) [--kit sky130|asap7] [--utilisation FRACTION] [--timeout SECONDS] [--mem-cap-gib GIB]`

The OpenROAD script: `read_lef`, `read_liberty`, `read_verilog` and `link_design` (a netlist, never an already-placed DEF), `read_sdc`, `initialize_floorplan` and `make_tracks` [@openroad-ifp], `place_pins` [@openroad-ppl], `global_placement -skip_io` then `global_placement` [@openroad-gpl] (the same two-call order as `bench def-roundtrip`), `detailed_placement` [@openroad-dpl] (which "performs detailed placement of instances to legal locations after global placement" [@openroad-dpl]: there is no separate legalise command), a report of the cell count and the half-perimeter wirelength in database units after each placement step (a Tcl procedure over the database: bounding box of the pin positions of every signal and clock net with two pins or more, pin positions from `getAvgXY` and the bounding box of I/O pins; its two values equal the `Final HPWL` and `legalized HPWL` that OpenROAD logs). For a corpus variant the same procedure then runs in a second OpenROAD process on `placed.def` of the corpus run (`read_lef`, `read_def`), so both numbers come from the same code over the same nets of the same netlist; the I/O pins stay where each tool put them (`floorplan.init` evenly spaced for `sc`, `place_pins` for OpenROAD), `write_def`, then the endpoint report tail `bench timing-correlate` also prints (`UNITS`, then one `EP <pin> <slack>` line per timing endpoint, the late slack, worst of rise and fall). OpenROAD's global placement follows RePlAce [@replace19] and its legalisation Abacus [@abacus08]; neither is the algorithm of this project's own `place.global`/`place.legalize`, so a difference between the two is not necessarily an error in either.

No power grid and no routing: the command places only, and reports the endpoint slack of that placement. No repair step runs (`repair_design`, `repair_timing`, `repair_clock_nets`). Every setting is printed with the value used, and "(default)" on a value that was not given on the command line.

The run is under the hidden `bench corpus measure` (its own process, so the reported CPU time and peak memory are exact, not those of the whole command), with a wall time limit (default 1800 s) and a memory cap (default 8 GiB), both printed the same way. A memory cap above the memory available on the host when the run starts (`MemAvailable` of `/proc/meminfo`) is refused: the cap is enforced by sampling, so above that the kernel kills the run first. Output, under `out/ref-pnr/<design or top>/`: `flow.tcl` (the filled script), `flow.log` (OpenROAD's full output, the exact form `bench timing-correlate`'s `parse_tool` already reads) and `placed.def`.

## Gate

The suite has no gate: it is the reference placement that the wire-model correlation gate (#61, #336) compares our own placement timing against, not a pass or fail test on its own.

## Results

Needs `nix develop .#ref`. `cargo xtask bench ref-synth --design NAME` first for a pinned design, or `cargo xtask bench corpus pnr --variant ID --kit KIT` (in `nix develop .#synth`) for a corpus variant.

| Design | Cells | Endpoints | Worst endpoint slack (ns) | Wall time (s) | Peak RSS (MiB) |
| --- | --- | --- | --- | --- | --- |
| `cdc-fifo-gray` | 306 | 108 | -0.151 (`_390_/D`) | 0.6 | 131 |

No result file is recorded: this table is written by hand from the log of the run, as [Placement on sky130 designs](/benchmarks/placement-sky130/) does for its own suite.

Corpus variant `ibex.minimal`, in `nix develop .#synth` then `.#ref`: `cargo xtask bench corpus pnr --variant ibex.minimal --kit KIT --jobs 1 --threads 4` (ASAP7 with `--set wire.layers=9`: wire RC from the layers M1 to M9), then `cargo xtask bench ref-pnr --variant ibex.minimal --kit KIT`. Same kept netlist and SDC for both tools, the floorplan of the run's `floorplan.json` (utilisation 0.5, aspect ratio 1, core margin 5 um), OpenROAD `6556255d82c707820dd400e9b8cf331b378b735e`. Both kits have 1000 database units per micron in their tech LEF.

| Kit | Placement | Cells | HPWL after global placement (dbu) | HPWL after detailed placement (dbu) |
| --- | --- | --- | --- | --- |
| sky130 | `sc` | 17259 | not measured | 421207636 |
| sky130 | OpenROAD | 17259 | 473885308 | 501474085 |
| ASAP7 | `sc` | 17989 | not measured | 54375741 |
| ASAP7 | OpenROAD | 17989 | 58895374 | 62274553 |

Every HPWL is measured by the one Tcl procedure of this command (over the database of OpenROAD after `detailed_placement`, and over the DEF of the `sc` run read by OpenROAD), so the net set and the pin reference point are the same. What differs is the I/O pin positions (`floorplan.init` for `sc`, `place_pins` for OpenROAD) and the placement itself. The `sc` run alone reports 421373738 dbu (sky130) and 54239506 dbu (ASAP7) for `place.detailed`, its own measure, which differs from the common one by under 0.4 %. There is no `sc` figure after global placement because the run keeps no DEF there. OpenROAD reports 2536 endpoints on sky130 and 2311 on ASAP7; the worst endpoint slack is 783121.865 ps on sky130 (the corpus SDC is in picoseconds and is read in the nanosecond unit of the Liberty files) and -3462.819 ps on ASAP7.
