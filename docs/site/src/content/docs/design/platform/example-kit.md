---
title: Example kit
description: The files the user guide runs on, where each comes from and how the release builds them.
---

The user guide runs on one set of files, the example kit, which a user downloads as the release asset `siliconcraft-example-kit.tar.xz`. It holds the sky130 HD standard cell library, two designs and the Tcl flow scripts of the guide. The guide examples check the pages in a kit built for each run, with `siliconcraft` on `PATH`, so a page shows the commands a user types.

## Decisions

- **Contents.** The kit holds what the flows of the guide read and nothing else: the Liberty files of the sky130 HD corners tt, ss and ff (the corners chapter), the technology LEF and the cell LEF files, the RTL of the designs with their licence files, an SDC per design and a UPF for the counter. No GDS, SPICE or Verilog cell models: no flow of the guide reads them. No RC extraction rules: the only rules file in the repository (`crates/craft-rcx-rules/data/`) states no licence (`data-sources.toml`), so the kit flows time with the estimated wires.
- **Sources stay outside the repository.** `example-kit/` holds only our own files (scripts, README, the counter, the constraints). Every other file is named in `example-kit/pins.toml` by its source, its path in the source repository and its SHA-256, and the sources in `example-kit/sources.toml` by GitHub repository and full commit, the commit that the Nix file of the development copy pins (a test compares them). `cargo xtask example-kit pin` writes the pins from the development copies.
- **One build, three ways to the files.** `cargo xtask example-kit build` takes each file from the development copy (`SC_SKY130_HD`, `SC_RTL_BENCH`), else from `nix build`, else downloads it: a sky130 file from `raw.githubusercontent.com/<repository>/<commit>/<path>`, a design file from the release archive of its suite, whose published SHA-256 is pinned too; every way checks every digest, so the kit is the same whichever way built it. The release job downloads: the kit is platform independent, so it is built once, in the global job of the release workflow (an `extra-artifacts` entry of `dist-workspace.toml`), on a hosted runner without Nix. Installing Nix there was the other choice; it costs minutes per release for files that a checksum list pins as well.
- **Reproducible archive.** The archive is a `.tar.xz` with sorted names, time 0 and owner 0, so the same pins give the same bytes.
- **The first try.** `counter.tcl` takes an 8-bit counter from RTL to a routed layout in seconds. The release smoke job runs it with the `siliconcraft` of each Linux archive and an empty environment (`cargo xtask example-kit smoke`).
- **Scripts.** The scripts are Tcl flow scripts ([Flow scripts](/design/platform/flow-scripts/)). `library.tcl` builds and loads the library of a corner, `steps.tcl` holds the steps from a netlist to a routed layout as procedures, and `flow.tcl` and the one-step scripts (`synth.tcl` to `route.tcl`, each from the checkpoint of the one before) call them. The scripts set their knobs themselves (`knob set`, and `-knobs` for one call), so every script runs with no `--set`: `steps.tcl` names the clock buffers (`cts.cells`) and times the reports after clock tree synthesis with the propagated clocks, and `designs/ibex/design.tcl` sets the placement knobs of the core. The writers make the folders of their output files, so the kit has no `out/` folder. The cell LEF files are a `glob` in `library.tcl`; the file list of the design stays a generated `files.tcl`, because the order of the sources is the order of compilation and the list also holds the headers, include folders and macro definitions, which no pattern gives.
- **Guide examples.** `cargo xtask examples` builds a kit into its private working directory, puts the built `siliconcraft` first on `PATH` and runs every page from the kit folder. Until the chapters are rewritten for the kit, the working directory also links the repository entries and `target/debug/siliconcraft`, so the pages that still use them keep running.

## The design of the kit

The design is the minimal configuration of the Ibex RISC-V core (lowRISC, Apache-2.0) as the rtl-bench suite packages it (`ibex.minimal` of release v0.2.2), about 11 000 cells on sky130 HD. The constraints are those of the suite in ns, at the 13 ns period of the sky130 runs of the suite in the SiliconCraft benchmarks.

A design of the rtl-bench suite would also bring a simulation view with workloads, but none of the candidates goes through the flow in a time a reader waits for. Each candidate ran with the kit's own script (synthesis with `buffering = logical`, then the steps of `steps.tcl`) on 2026-12-08 on a 28-thread host shared with other work (load average 25 to 130), 6 to 8 threads per run, the release build of that day:

| Candidate (rtl-bench v0.2.0-rc1) | Size after `lower` | Result |
| --- | --- | --- |
| CORE-V Wally `rv64gc` | | `elaborate` fails: `RTL0202`, the cache RAM is written by two procedures on disjoint bit ranges |
| BSG Manycore `pod_1x1` | 64 000 flops, 1.6 M AND nodes | stopped after 7 minutes in `synthesize`, above 23 GB resident |
| Vortex `default` | 129 000 flops, 1.6 M AND nodes | still in `synthesize` (stage `dce`) after 57 minutes, then stopped; with `synth.seq_constprop` and `synth.scorr` off, synthesis took 35 minutes and the run was stopped in global placement 8 minutes later |
| Caliptra `core` | 243 000 flops, 3.8 M AND nodes | still in `synthesize` (stage `dce`) after 57 minutes, then stopped |
| Ibex `minimal` (rtl-bench suite) | 11 000 cells | RTL to routed layout in 6 minutes 51 seconds at the default thread count, 3.5 GB peak; no global route overflow and no detailed route violation |

The rtl-bench memories are flops in these runs: the suite's macro modules have flop models, and the kit has no memory views. The rtl-bench package sets no sky130 period for these variants, so it generates no SDC for them, and its generated SDC form (`remove_from_collection`) is refused by the SDC reader (`SDC0013`).

The kit sets no placement knob for Ibex: global placement takes the density 0.60 and the routability passes by default. With the density at 1.0 and no passes the cells of the core sit at full density and the global route ends with 73 700 um of overflow after 20 iterations, with 0.60 and no passes with 4 400 um, and with both at the defaults with none (ibex.minimal, sky130 HD, utilisation 0.5, the kit placement and repair steps).

## What would change it

- An rtl-bench design that goes through the whole flow in minutes, with a sky130 period: it replaces Ibex, and its simulation view gives the power chapter its activity.
- A licensed RC rules file for sky130: the kit gets it and the flows extract.
