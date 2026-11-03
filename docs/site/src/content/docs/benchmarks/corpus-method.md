---
title: Corpus and harness
description: The PULP benchmark corpus, how the harness measures it and how runs are recorded.
sidebar:
  order: 1
---

## Corpus

The RTL benchmark corpus is the PULP benchmark suite (`pulp-platform/eda-benchmarks`), release package `pulp-benchmarks-v0.1.0.tar.gz`: 23 variants of 16 designs, from about 10k to about 100M cells. Each variant brings its file list (`filelist.f`), its Slang options (`yosys-slang.args`), and per technology an SDC (`default.sdc`) and a Yosys script (`yosys.tcl`); the package has ASAP7 only.

- **Pin.** `nix/pulp-bench.nix` fetches the package by URL and hash (`.#pulp-bench`). `SC_PULP_BENCH` points at it in `nix develop .#synth` and `.#ref`; `cargo xtask cache --gcroots --synth` or `--ref` keeps it. The package names its release (`VERSION`) and source commit (`SOURCE_COMMIT`).
- **Manifest.** `bench/corpus/pulp.toml` is generated from the package by `cargo xtask bench corpus manifest`; `--check`, also run before every sweep, fails if it differs. Per variant: id, design, description, cell estimate, clock period, top, technologies, Slang options, black-box memory cells and targets.
- **Targets.** `elaborate` (every variant), `synth` (a Yosys script exists), `full-flow` and `pnr` (an SDC and no memory macro; 9 variants). `sc-elaborate`, `yosys-elaborate`, `sc-synth-sky130` and `sc-synth-asap7` run.
- **Results** are tracking only: no expected status, no gate. One JSON file per sweep named `<UTC time>-<target>.json`, never rewritten, written to `target/bench/corpus/pulp/<target>/` or, with `--record` (a tree without changes and a HEAD reachable from `origin/main`), to `bench/results/corpus/pulp/<target>/`, so every recorded run names one main commit, with identity, versions, outcome, size, cost and machine fields. The load average is recorded with every result and read when results are compared. Results stay in this repository while all inputs are open; a corpus with commercial PDKs is never published, because PDK and cell names are under NDA.

### Measuring

`cargo xtask bench corpus elaborate [--tool sc|yosys] [--variant ID] [--max-size 5M] [--timeout 1800] [--mem-cap 24]` runs each variant in its own process. `sc` runs `rtl.read` and `synth.elaborate` with the pinned slang worker on the variant's file list and top, with the variant's Slang options as knobs of `synth.elaborate`; an option the harness does not know stops the sweep. `yosys` runs the package's `make elaborate` with Yosys 0.70.

`bench corpus measure` runs the command as a child subreaper, kills the whole process tree at the time limit or the memory cap, and records a signal it did not send as `crash` and a worker failure as `worker_error`. Process tree measurement requires Linux; the corpus elaboration, synthesis and profiling commands report an error on other platforms before starting tools. `max_rss_mib` is the largest resident set of one process of the tree (`getrusage(RUSAGE_CHILDREN)`); `sampled_peak_mib` is the largest sum over the tree in one 100 ms sample, which the cap compares with. `sha256` is the hash of the encoded Word IR.

### Synthesis

`cargo xtask bench corpus synth [--kit sky130|asap7] [--variant ID] [--max-size 5M] [--cpu-limit 1800] [--mem-cap GIB] [--jobs N]` takes each variant through our flow with the library of the kit and the Slang options as knobs. The kits:

| Kit | Target | Library | `dont_use` | Time unit |
| --- | --- | --- | --- | --- |
| `sky130` (default) | `sc-synth-sky130` | sky130_fd_sc_hd, TT 025C 1v80 (`SC_SKY130_HD`) | `library.sky130_hd` of `bench/reference/synth.toml` | ns |
| `asap7` | `sc-synth-asap7` | asap7sc7p5t RVT TT NLDM, the five groups INVBUF, SIMPLE, AO, OA and SEQ built into one library with the 1x tech and cell LEF (`SC_ASAP7`, `nix/asap7.nix`) | `kit.asap7` of the same file: the list of the OpenROAD flow scripts ASAP7 platform without `ICG*`, so the integrated clock gates are used | ps |

The steps are `lib.load`, `rtl.read`, `synth.elaborate`, `synth.lower`, `synth.logic_opt`, `io.read_sdc`, `synth.map`, `synth.insert_ties`, `synth.check`, `io.write_verilog`. Each step is one `sc run --from S --to S` that resumes from the run of the step before, under `bench corpus measure`, so every step has its wall time, CPU time and peak memory.

After `io.write_verilog` the written netlist is timed with the steps `timing_estimate` and `timing_correlate` (our timer in the two delay modes, `timing.wire = none`, the netlist read back and flattened) and, when `SC_OPENSTA` is set (`nix develop .#ref`), `timing_opensta`; each is measured like the other steps and left out of the row totals of wall time, CPU time and memory (the step rows have them). The constraint file is copied with every clock period set to 10000 (the library time unit, ns). Half of it is above the longest critical path of the corpus (3.3 us), so no check fails. OpenSTA holds times in single precision; near 10000 ns its step is below 1 ps, and a path of a few stages agrees to a few ps (0.9668 ns on `serial_link.default` against our 0.9695 ns). The period is written in the time unit of the library (10000 for sky130, 10000000 for ASAP7), so both kits get the same 10 us. Its `set_input_delay` and `set_output_delay` values are set to 0 for both kits. For sky130 its `set_driving_cell` commands are removed (the ASAP7 cell is not in the sky130 library); for ASAP7 they stay, with `set_load` and the rest of the file as written. The copy is edited by whole Tcl commands, split the way Tcl does (a newline inside braces or brackets does not end a command; a backslash before a newline continues it), so a port list over many lines stays intact. The corpus files are written in ps: for sky130 they are read in the ns of the library, so their io delays of 100 would dominate every path from or to a port. For ASAP7 the units match, and the io delays are still set to 0 so that the column means the same on both kits: the arrival is the pure logic delay of the critical path (register to register, port to register, register to port, port to port), the shortest clock period of the area-only flow. The row records the path with the worst setup slack: its delay from the launch edge (the time of the launch edge itself is not counted), its start and end (pin names for our timer, instance or port names for OpenSTA) and the number of endpoints with a setup slack (a sanity check). WNS, TNS and violators are not recorded. A timer that fails does not fail the row: the status, failed step, first error and error code of the row describe the synthesis flow (and the netlist check), and the outcome of each timing step (status, first error, error code read from the step log) is in the `timing` field of the row; the columns of a failed step are absent. The failure class of a timing step is `timing/<step>/<code or status>`, and the dashboard marks the row `timing failed`; without `SC_OPENSTA` the OpenSTA columns are absent and the run says so once. Warnings of OpenSTA are recorded in the row.

The constraint file is the `asap7/default.sdc` of the variant (the package has no other). Its `set_driving_cell` names `INVx1_ASAP7_75t_R`. The sky130 library does not have it; `io.read_sdc` warns with `SDC0019` (file, line and cell name). On ASAP7 the file is read as written, in the ps and fF of the library. `synth.map` does not use driving cells, so the cell and `set_load 1.0` have no effect on the netlist; the timing steps read them on ASAP7.

The cells, flip-flops, latches, clock gates and area of a row come from the netlist and the Liberty files of the kit: a cell with `clock_gating_integrated_cell` is a clock gate, one with an `ff` or `ff_bank` group a flip-flop and one with a `latch` or `latch_bank` group a latch, whatever its name.

The limit of a variant is CPU time: the sum over its steps of the user and system time of every process of the tree (`--cpu-limit`, default 1800 s). The wall time limit is 4 times that, as a backstop. The step that reaches a limit is killed and recorded as `timeout` with the limit that was reached; a step that would start with the budget spent is recorded as `timeout` and not started. The memory cap applies to each step; it defaults to the memory of the host divided by `--jobs`, and the command refuses a `--mem-cap` with `--jobs` times it above the memory of the host. The first failing step ends the variant. A failure of the harness itself (file list, constraint file, process measurement, netlist) is a failed row of its step, not an error of the sweep. Cells, flops and area are those of the written netlist with every module instance counted. The result file is `<UTC time>-sc-synth-sky130.json` under `bench/results/corpus/pulp/sc-synth-sky130/` with `--record`, else under `target/bench/corpus/pulp/sc-synth-sky130/`.

Run times, sizes and memory per design are on the data pages: [Corpus elaboration](/benchmarks/corpus-elaborate/) and [Corpus synthesis](/benchmarks/corpus-synth/).

## What would change it

- A newer package release, a sky130 technology directory or a synthesis target changes the manifest and adds result files.
- A corpus that needs more than the release package (generated RTL, our own variants) needs a nix derivation that builds the package from a pinned clone.
