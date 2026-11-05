---
title: Corpus floorplan and placement, method
description: How the PULP benchmark corpus is taken through floorplan and placement, and the settings used.
sidebar:
  order: 4.5
---

## Method

`cargo xtask bench corpus pnr [--kit sky130|asap7] [--variant ID] [--max-size 5M] [--cpu-limit 2200] [--mem-cap GIB] [--jobs N] [--threads N] [--set NAME=VALUE] [--record] [--dry]` takes the variants of the [benchmark corpus](/benchmarks/corpus-method/) whose manifest `targets` hold `pnr` (an SDC and no memory macro; 9 of 23 variants, up to `redmule.default` at an estimated 5M cells) through floorplan and placement, after the same synthesis flow as [corpus synthesis](/benchmarks/corpus-synth/). It gives the user interface a large placed design and is the first measured baseline of place-and-route on real netlists.

**Steps.** Synthesis first, exactly as `bench corpus synth` runs it (full stage C): `lib.load`, `rtl.read`, `synth.elaborate`, `synth.lower`, `synth.logic_opt`, `io.read_sdc`, `synth.map`, `synth.insert_ties`, `design.uniquify`, `timing.drc`, `opt.buffer`, `timing.drc`, `synth.check`, `io.write_verilog`. Then `design.flatten` (`floorplan.init` refuses a design with a module instance; the synthesis steps keep the hierarchy, `hierarchy = "stored"`), `floorplan.init`, the global placement solver of ePlace [@eplace15] (`place.global`, `init = "center"`), the Abacus legaliser [@abacus08] (`place.legalize`, `scope = "all"`), the detailed placement of FastPlace-DP, NTUPlace3 and ABCDPlace [@fpdp05; @ntuplace3; @abcdplace20] (`place.detailed`, defaults) and `place.check` (`require = "legal"`). Each step is one `sc run --from S --to S` that resumes from the run before, under the measured process tree of `bench corpus measure`.

**Floorplan.** `utilisation = 0.5`, `aspect_ratio = 1.0`, `core_margin_um = 5.0`, the row site and the I/O pin layer of the kit's stage C data (`unithd` and `met2` for sky130). `floorplan.init` has no published default for utilisation, aspect ratio or margin; this is the value already used for a full placement leg of the corpus elsewhere (`bench/flows/synth-area.toml`, `bench/flows/timing-correlate.toml`), so the three pages agree, not a value from a published source.

**Threads and determinism.** The flow runs once at 1 thread and, when `--threads` (default: the physical cores of the host) is more than 1, once more at that count, each in its own run folder. `AGENTS.md` requires equal output at any thread count: before either folder is cleaned, the row compares the SHA-256 of every step's checkpoint file between the two runs, and the netlist cell count and the final HPWL too; a difference fails the variant at the step `determinism` instead of silently keeping one number.

**Checkpoint.** Every step of this harness is its own `sc run` process with its own run directory, so even a step that commits nothing (`place.check`) writes a full, self-contained checkpoint rather than the small alias it would write inside one multi-step `sc run`. The run directory of the last step that finished is kept, so the user interface can open it: the `--threads N` run's when there is one, else the 1-thread run's. Every other run folder and the written netlist (`out/netlist.v`) are deleted, as `bench corpus synth` already does for its own steps; keeping one costs one placed design's full checkpoint per variant, the same order of size as its netlist.

**Row.** Cells of the written netlist (every module instance counted, `synth_area::design_totals`), the half-perimeter wirelength of `place.detailed` (`hpwl_dbu`) and the density overflow of `place.global` (`overflow`), and one entry per thread count with its steps, wall time, CPU time and peak resident set (`ru_maxrss` of the process tree). The first failing step ends the variant; a harness error (file list, SDC, the netlist) is a failed row of its own step, never an error of the sweep.

**Limits.** `--cpu-limit` (default 2200, the same backstop as `bench corpus synth`) is the CPU time budget of each run of the flow, the sum over its steps; the wall time limit is 4 times it. `--mem-cap` applies to each step and defaults to the memory of the host divided by `--jobs`. `--set NAME=VALUE` (repeatable) adds a knob after the harness knobs for experiments and refuses `--record`; `--set run.threads` is refused, `--threads` sets it.

**Results** are tracking only, like the rest of the corpus: no expected status, one JSON file per sweep (`sc-pnr-sky130` or `sc-pnr-asap7`, never rewritten), written to `target/bench/corpus/pulp/<target>/` or, with `--record` (a tree without changes and a HEAD reachable from `origin/main`), to `bench/results/corpus/pulp/<target>/`.

## Results

[Corpus floorplan and placement, sky130](/benchmarks/corpus-pnr/).

## What would change it

- A recorded sweep that finds a thread-count difference changes the harness (a soundness issue of the step it names, not of this page) before the result is kept.
- A change to the corpus manifest (a newer package release, a new SDC) changes which variants have the `pnr` target.
