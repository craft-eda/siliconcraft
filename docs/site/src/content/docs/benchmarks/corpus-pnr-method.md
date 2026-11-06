---
title: Corpus floorplan and placement, method
description: How the PULP benchmark corpus is taken through floorplan and placement, and the settings used.
sidebar:
  order: 4.5
---

## Method

`cargo xtask bench corpus pnr [--kit sky130|asap7] [--variant ID] [--max-size 5M] [--cpu-limit 2200] [--mem-cap GIB] [--jobs N] [--threads N] [--set NAME=VALUE] [--record] [--dry]` takes the variants of the [benchmark corpus](/benchmarks/corpus-method/) whose manifest `targets` hold `pnr` (an SDC and no memory macro; 9 of 23 variants, up to `redmule.default` at an estimated 5M cells) through floorplan and placement, after the same synthesis flow as [corpus synthesis](/benchmarks/corpus-synth/). It gives the user interface a large placed design and is the first measured baseline of place-and-route on real netlists.

**Steps.** Synthesis first, exactly as `bench corpus synth` runs it (full stage C): `lib.load`, `rtl.read`, `synth.elaborate`, `synth.lower`, `synth.logic_opt`, `io.read_sdc`, `synth.map`, `synth.insert_ties`, `design.uniquify`, `timing.drc`, `opt.buffer`, `timing.drc`, `synth.check`, `io.write_verilog`. Then `design.flatten` (`floorplan.init` refuses a design with a module instance; the synthesis steps keep the hierarchy, `hierarchy = "stored"`), `floorplan.init`, `floorplan.tapcells` (the tap cell and distance of the kit, below), the global placement solver of ePlace [@eplace15] (`place.global`, `init = "center"`), the Abacus legaliser [@abacus08] (`place.legalize`, `scope = "all"`), the detailed placement of FastPlace-DP, NTUPlace3 and ABCDPlace [@fpdp05; @ntuplace3; @abcdplace20] (`place.detailed`, defaults) and `place.check` (`require = "legal"`). Each step is one `sc run --from S --to S` that resumes from the run before, under the measured process tree of `bench corpus measure`.

**Tap cells.** `floorplan.tapcells` runs after `floorplan.init` with the tap cell, distance and end cap cell of the kit, which are the settings of the reference platform. sky130: `sky130_fd_sc_hd__tapvpwrvgnd_1` every 14 um and no end caps (`flow/platforms/sky130hd/tapcell.tcl`). ASAP7: `TAPCELL_ASAP7_75t_R` every 25 um, also as the end cap (`flow/platforms/asap7/openRoad/tapcell.tcl`). The taps are fixed cells without nets, so they take row space in the placement and do not change the netlist. The kit data is in `bench/reference/synth.toml` (`tap_master`, `tap_distance_um`, `tap_endcap_master`) with its sources; a kit without a tap cell or distance is an error.

**Floorplan.** `utilisation = 0.5`, `aspect_ratio = 1.0`, `core_margin_um = 5.0`, the row site and the I/O pin layers of the kit's stage C data (`unithd`, `io_layers_horizontal = ["met3"]` and `io_layers_vertical = ["met2", "met4"]` for sky130, chosen as the [floorplan page](/design/floorplan/floorplan-init/) says); the other pin rules take their defaults. `floorplan.init` has no published default for utilisation, aspect ratio or margin; this is the value already used for a full placement leg of the corpus elsewhere (`bench/flows/synth-area.toml`, `bench/flows/timing-correlate.toml`), so the three pages agree, not a value from a published source.

**Threads and determinism.** The flow runs once per variant, at `--threads N` (default: the physical cores of the host). That output does not depend on the thread count is checked by its own command, `cargo xtask bench corpus pnr-determinism --variant ID [--kit sky130|asap7] [--threads N] [--set NAME=VALUE]`, which runs the flow at 1 thread and at N in separate run folders and compares the SHA-256 of every step's checkpoint file, the netlist bytes, the netlist cell count, the final HPWL and the failed step; a difference fails with the step `determinism`. It writes no result file and is run on small variants such as `ibex.minimal`, not on the large ones.

**Checkpoint and kept files.** Every step of this harness is its own `sc run` process with its own run directory, so even a step that commits nothing (`place.check`) writes a full, self-contained checkpoint rather than the small alias it would write inside one multi-step `sc run`. The run directory of the last step that finished is kept, so the user interface can open it. Beside it, in the variant folder `out/corpus/pulp/<sweep>/<variant>/`, stay `netlist.v` (the post-synthesis Verilog that the placement steps read, as written by `io.write_verilog`) and `flow.sdc` (the SDC the flow read: the corpus SDC as written on ASAP7, the converted copy with the reference driving cell and load on sky130), which `cargo xtask bench ref-pnr --variant` reads. Every other run folder is deleted.

**Row.** Cells of the written netlist (every module instance counted, `synth_area::design_totals`), the half-perimeter wirelength of `place.detailed` (`hpwl_dbu`) and the density overflow of `place.global` (`overflow`), and one entry for the run with its steps, wall time, CPU time and peak resident set (`ru_maxrss` of the process tree). The first failing step ends the variant; a harness error (file list, SDC, the netlist) is a failed row of its own step, never an error of the sweep.

**Limits.** `--cpu-limit` (default 2200, the same backstop as `bench corpus synth`) is the CPU time budget of each run of the flow, the sum over its steps; the wall time limit is 4 times it. `--mem-cap` applies to each step and defaults to the memory of the host divided by `--jobs`. `--set NAME=VALUE` (repeatable) adds a knob after the harness knobs for experiments and refuses `--record`; `--set run.threads` is refused, `--threads` sets it.

**Results** are tracking only, like the rest of the corpus: no expected status, one JSON file per sweep (`sc-pnr-sky130` or `sc-pnr-asap7`, never rewritten), written to `target/bench/corpus/pulp/<target>/` or, with `--record` (a tree without changes and a HEAD reachable from `origin/main`), to `bench/results/corpus/pulp/<target>/`.

## Results

[Corpus floorplan and placement, sky130](/benchmarks/corpus-pnr/).

## What would change it

- A thread-count difference found by `pnr-determinism` is a soundness issue of the step it names; it is fixed before results of that variant are kept.
- A change to the corpus manifest (a newer package release, a new SDC) changes which variants have the `pnr` target.
