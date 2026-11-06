---
title: Reference placement, method
description: The pinned OpenROAD-flow-scripts flow that places a netlist and SDC from floorplan through detailed placement, stage by stage.
sidebar:
  order: 12
---

`cargo xtask bench ref-pnr` is the reference side of the comparison of our placement with the open reference flow; the method is on the design page [Comparison with the reference flow](/design/placement/reference-comparison/).

## Inputs

- **Flow.** OpenROAD-flow-scripts (ORFS), `SC_ORFS` (`nix develop .#ref`, `nix/orfs.nix`): commit `d4559fcdd0b460bada482e3f91d36c3bbcf0587c`, the flow Makefile, its scripts and the `sky130hd` and `asap7` platforms, read unmodified. Its tools: the OpenROAD of `nix/openroad-rev.nix` (`SC_OPENROAD`, commit `6556255d82c707820dd400e9b8cf331b378b735e`), Yosys 0.70 (`SC_YOSYS`) and the Python and GNU make of the shell. The command prints the version each tool reports.
- **Corpus variants.** `--variant ID --kit sky130|asap7` reads what `cargo xtask bench corpus pnr --variant ID --kit KIT` kept in its variant folder: `netlist.v` (the netlist our placement steps read), `flow.sdc` (the SDC our flow read), `floorplan.json` (utilisation, aspect ratio, core margin, row site and I/O pin layers that `floorplan.init` used) and `placed.def` (our placement). The folder is the newest sweep of the kit that kept a netlist, or `--run-dir DIR`. The top is the manifest's. A missing file, a `--utilisation` option, or a `floorplan.*` knob among the run's `--set` arguments is refused.
- **Designs.** `--design NAME` runs a pinned design of [pinned designs](/design/frontend-and-synthesis/pinned-designs/) (sky130, the netlist of `cargo xtask bench ref-synth --design NAME`, aspect ratio 1, core margin 2 um); `--netlist FILE --sdc FILE --top NAME [--kit K]` runs any netlist. Both take `--utilisation` (default 0.5, printed as a default).
- **Kit.** sky130 is the ORFS platform `sky130hd`, ASAP7 the platform `asap7`. The command refuses a platform whose Liberty files (`LIB_FILES`, compared by file name without `.gz`) or row site (`PLACE_SITE`) are not the kit's, so both flows time and place with the same library.

## Design configuration

The command writes `config.mk` in the output folder with our inputs only, each with its reason as a comment:

| ORFS variable | Value |
| --- | --- |
| `PLATFORM` | `sky130hd` or `asap7` |
| `DESIGN_NAME` | the top module |
| `SYNTH_NETLIST_FILES` | our netlist: ORFS "skips synthesis and uses the supplied netlist files" [@orfs-variables] |
| `SDC_FILE` | our SDC |
| `CORE_UTILIZATION` | the utilisation in percent (`50`) |
| `CORE_ASPECT_RATIO`, `CORE_MARGIN` | aspect ratio and core margin in um of our floorplan |
| `IO_PLACER_H`, `IO_PLACER_V` | the pin layers of our floorplan (below) |
| `ADDITIONAL_LEFS`, `ADDITIONAL_LIBS` | a corpus variant with memory macros only: the generated LEF and Liberty views that our run used (from its `floorplan.json`), so both flows place and time the same macros; the Liberty files then count with the kit's in the check of `LIB_FILES`. ORFS places the macros with its own macro placer in `2_2_floorplan_macro` and connects their supply pins by the platform's global connections, so the views name them `VPWR` and `VGND`; our flow moves them in the mixed-size global placement |
| `CORNER` | `TC` on `asap7`, the TT Liberty files of the kit; the platform default is `BC` [@orfs-asap7-config] |
| `GPL_KEEP_OVERFLOW` | `0`: timing-driven global placement keeps no change of its own `repair_design` calls (below) |
| `NUM_CORES` | `--threads` (default: the physical cores of the host) |
| `WORK_HOME`, `OPENROAD_EXE`, `YOSYS_EXE`, `PYTHON_EXE` | the output folder and the tools of the shell |

Everything else comes from the platform `config.mk` or the defaults of ORFS. `make vars` (ORFS `flow/util/generate-vars.sh`) writes every variable after the Makefile resolved it; the command prints every one that the stage scripts or the platform Tcl files name, and every one of ours, with its source: our input, the platform `config.mk`, the ORFS default (`flow/scripts/variables.yaml`) or the ORFS Makefile. The list is kept as `settings.tsv`. A variable of ours that ORFS resolves to another value (a platform that assigns it with `=`) is refused, and so is a flow variable that is not ours but is set in the environment of the command, since it would replace the platform or ORFS value.

**Pin layers.** The kit data has two lists, `io_layers_horizontal` and `io_layers_vertical`, the layer of `IO_PLACER_H` and `IO_PLACER_V` of the platform `config.mk` of the pinned flow plus the next layer of the same direction that the platform power grid leaves free at the die edge (see the [floorplan page](/design/floorplan/floorplan-init/)): sky130 `met3` and `met2 met4`, ASAP7 `M4` and `M5 M7`. They are written as `IO_PLACER_H` and `IO_PLACER_V` (several layers separated by spaces), and our `floorplan.init` takes the same lists. `place_pins` takes one layer or a list per direction [@openroad-ppl].

## Stages

One `make --file=<SC_ORFS>/flow/Makefile DESIGN_CONFIG=config.mk FLOW_VARIANT=<variant> <targets>` per stage, run in the output folder under the hidden `bench corpus measure` (its own process, so the CPU time and peak memory are those of that stage only) with a wall time limit (default 1800 s) and a memory cap (default 8 GiB) per stage. ORFS runs each stage as its own OpenROAD process that reads the database of the stage before and writes its own, and its `do-` targets run a stage without checking dependencies [@orfs-makefile]; so one `make` call measures one stage. A memory cap above the memory available on the host when the command starts (`MemAvailable` of `/proc/meminfo`) is refused. The time of a stage includes the start of `make`, the short OpenROAD run that ORFS makes for the header of each stage log, and the reading of the Liberty and LEF files.

| Stage | `make` targets | What ORFS does |
| --- | --- | --- |
| `1_synth` | `synth` | Yosys copies our netlist [@orfs-synth-preamble]; OpenROAD reads it with the SDC and removes logic that reaches no output (`eliminate_dead_logic`) |
| `2_1_floorplan` | `do-2_1_floorplan` | `initialize_floorplan -utilization -aspect_ratio -core_space -site` [@openroad-ifp], the platform tracks, `repair_tie_fanout`, then `repair_timing` with unbuffering, sizing and pin swaps unless `SKIP_FLOORPLAN_REPAIR_TIMING` [@orfs-floorplan] |
| `2_2_floorplan_macro` | `do-2_2_floorplan_macro` | macro placement (none in these designs) |
| `2_3_floorplan_tapcell` | `do-2_3_floorplan_tapcell` | tap cells of the platform script (`TAPCELL_TCL`) |
| `2_4_floorplan_pdn` | `do-2_4_floorplan_pdn do-2_floorplan do-2_floorplan.sdc` | the power grid of the platform script (`PDN_TCL`) |
| `3_1_place_gp_skip_io` | `do-3_1_place_gp_skip_io` | `global_placement -skip_io` [@openroad-gpl] |
| `3_2_place_iop` | `do-3_2_place_iop` | `place_pins` on the two pin layers [@openroad-ppl] |
| `3_3_place_gp` | `do-3_3_place_gp` | `remove_buffers`, `buffer_ports`, then timing-driven and routability-driven `global_placement` [@orfs-global-place] |
| `3_4_place_resized` | `do-3_4_place_resized` | `repair_design` [@orfs-resize] |
| `3_5_place_dp` | `do-3_5_place_dp do-3_place` | `detailed_placement` [@openroad-dpl], `improve_placement`, `optimize_mirroring` [@orfs-detail-place] |
| `3_5_place_dp` (no repair) | `do-3_5_place_dp`, variant `no_repair` | the same detailed placement on the result of `3_3_place_gp` |

Timing-driven global placement calls `repair_design` at overflow thresholds to find the critical nets; with the default `-keep_resize_below_overflow 1.0` "all timing-driven iterations" keep its changes [@openroad-gpl]. `GPL_KEEP_OVERFLOW = 0` passes `0`, so every call is reverted, `3_3_place_gp` is a placement of the netlist without repair, and `3_4_place_resized` holds the whole `repair_design`. The placement without repair is ORFS's own stage: the command copies `3_3_place_gp.odb` and `2_floorplan.sdc` of the variant `base` into the results folder of the variant `no_repair`, under the names that the detailed placement script loads (`3_4_place_resized.odb`, `2_floorplan.sdc`), and runs `do-3_5_place_dp` there.

## Outputs

Under `out/ref-pnr/<variant>-<kit>/` (or the design or top name), cleared at the start: `config.mk`, `settings.tsv`, the ORFS folders `results/`, `logs/`, `objects/` and `reports/`, `stages/` with the log and the measurement of each stage, and two DEFs written by `write_def` from the databases:

- `orfs-no-repair.def`: detailed placement without repair (`no_repair/3_5_place_dp.odb`);
- `orfs-repair.def`: the ORFS result with repair (`base/3_5_place_dp.odb`).

The command prints the tools, the settings, a row per stage (wall time, CPU time, `ru_maxrss` and the sampled peak of the resident sets, in MiB) and for each DEF the cell count and the half-perimeter wirelength in database units. The wirelength is one Tcl procedure over the database: the bounding box of the pin positions of every signal and clock net with two pins or more, an instance pin at the centre of the bounding box of its shapes in the instance (`getBBox`) and an I/O pin at the centre of its box. These are the pin positions of `sc-place`, so the number equals the wirelength of `place.check` on the same DEF; [Placement scoring, method](/benchmarks/place-eval-method/) checks it. For a corpus variant the same procedure runs on `placed.def` of the corpus run (`read_lef` of the kit, `read_def`), so the three numbers come from one measure. The command reports no endpoint slack (`cargo xtask bench place-eval` scores the DEFs); the load average is printed at the start and the end.

OpenROAD's global placement follows RePlAce [@replace19] and its legalisation Abacus [@abacus08]; neither is the algorithm of our own `place.global` or `place.legalize`.

## Gate

None. The command is the reference side of a comparison, not a pass or fail test.

## Results

Corpus variants in `nix develop .#synth`: `cargo xtask bench corpus pnr --variant ID --kit KIT --jobs 1 --threads 4`, then in `nix develop .#ref`: `cargo xtask bench ref-pnr --variant ID --kit KIT` (20 threads, the physical cores of the host; load average below 2.5 at the start of each run), measured on 2026-11-06 with the tree of this page. Wall time in seconds and peak resident set (`ru_maxrss`) in MiB per stage:

| Stage | ibex.minimal sky130 | ibex.minimal ASAP7 | serial_link.default sky130 | serial_link.default ASAP7 |
| --- | --- | --- | --- | --- |
| `1_synth` | 2.1 s, 182 | 3.4 s, 255 | 1.7 s, 168 | 3.1 s, 244 |
| `2_1_floorplan` | 4.8 s, 206 | 37.6 s, 296 | 3.8 s, 191 | 14.7 s, 285 |
| `2_2_floorplan_macro` | 1.0 s, 151 | 2.5 s, 226 | 0.8 s, 145 | 2.5 s, 222 |
| `2_3_floorplan_tapcell` | 1.0 s, 151 | 2.5 s, 225 | 0.9 s, 145 | 2.5 s, 221 |
| `2_4_floorplan_pdn` | 2.0 s, 171 | 3.1 s, 246 | 1.8 s, 161 | 3.1 s, 239 |
| `3_1_place_gp_skip_io` | 1.9 s, 190 | 3.6 s, 265 | 1.4 s, 169 | 3.2 s, 251 |
| `3_2_place_iop` | 1.0 s, 156 | 2.6 s, 229 | 1.1 s, 148 | 2.5 s, 225 |
| `3_3_place_gp` | 24.2 s, 510 | 29.0 s, 636 | 16.2 s, 469 | 18.6 s, 593 |
| `3_4_place_resized` | 11.3 s, 334 | 15.7 s, 425 | 8.6 s, 310 | 10.2 s, 400 |
| `3_5_place_dp` | 14.6 s, 352 | 17.4 s, 449 | 12.3 s, 319 | 12.2 s, 417 |
| `3_5_place_dp` (no repair) | 13.2 s, 354 | 17.2 s, 449 | 9.7 s, 322 | 12.1 s, 420 |

CPU time of `3_3_place_gp`: 56.8 s, 59.6 s, 32.8 s and 38.1 s. Most of the time of `2_1_floorplan` on ASAP7 is the floorplan `repair_timing` (203.8 s of CPU time for ibex.minimal). No result file is recorded; the table is written by hand from the output of the runs. Cells and wirelength of the two DEFs are on the design page.
