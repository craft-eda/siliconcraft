---
title: ORFS reference flow, method
description: The pinned OpenROAD-flow-scripts flow behind `bench corpus pnr --flow orfs`, stage by stage from synthesis through routing.
sidebar:
  order: 26
---

`cargo xtask bench corpus pnr --flow orfs` is the reference side of the comparisons of our flow with the open reference flow; the method is on the design page [Comparison with the reference flow](/design/placement/reference-comparison/). One runner runs every ORFS stage, and the timing keys of its rows come from the judge of the corpus (`front.rs`) on the DEF of the stage `4_1_cts`, the one that times our flow.

## Inputs

- **Flow.** OpenROAD-flow-scripts (ORFS), `SC_ORFS` (`nix develop .#ref`, `nix/orfs.nix`): commit `d4559fcdd0b460bada482e3f91d36c3bbcf0587c`, the flow Makefile, its scripts and the `sky130hd` and `asap7` platforms, read unmodified. Its tools: the OpenROAD of `nix/openroad-rev.nix` (`SC_OPENROAD`, commit `6556255d82c707820dd400e9b8cf331b378b735e`), Yosys 0.70 (`SC_YOSYS`) and the Python and GNU make of the shell.
- **Variants.** `--variant ID --kit sky130|asap7` runs ORFS on the RTL of the variant as the corpus reads it (the file list, defines and Slang options of the package), with the constraint file of the variant at its period. `--from placement --from-dir DIR` starts at the placement instead: the netlist `netlist.v` and the constraint file `flow.sdc` that a run of our flow kept in `DIR/<variant>/` go to ORFS, whose stage `1_yosys` copies the netlist (`SYNTH_NETLIST_FILES`). `DIR` is only read; the run writes its own folder, and `--run-dir` is refused with `--flow orfs`. The run refuses a `DIR` whose floorplan record (`floorplan.json`) has another utilisation than the one ORFS takes (the table of the corpus, as our flow). A variant with memory macros is refused by name: the ORFS job has no views or macro placement for it.
- **Stages.** `--from` and `--to` take our stage names (`synth`, `placement`, `cts`, `routing`; `--to` defaults to `cts`). `synth` is `1_yosys` and `1_synth`, `placement` the stages `2_*` and `3_*`, `cts` is `4_1_cts` and `routing` is `5_1_grt`, `5_2_route`, `5_3_fillcell` and `6_finish`. A stage ORFS has no counterpart for (`elaborate`) is refused. `--from cts` and `--from routing` continue the databases that an earlier run left in `DIR/<variant>/orfs/results/` (`--from-dir DIR`); they are copied into the run folder of the new run. A folder of our flow (a variant folder without `orfs/results`) starts the stage from our files instead: `--from cts` imports `pre-cts.def`, the placement before our clock tree steps, and `--from routing` imports `placed.def`, the placement with our clock tree, each with the LEF files of the platform as the database the stage loads, and `flow.sdc` as its constraint file. A folder of our flow must have built its clock tree: `pre-cts.def` and `post-cts.def` (our design right after `cts_refine`, before the repairs) are both needed for `--from cts` and `--from routing`, and a missing one is named in the error. `--front`, `--front-at` and `--min-search` are refused with such a folder, which has one run per variant and not one per period. A run from `cts` sets `SKIP_CTS_REPAIR_TIMING = 1`, which skips `repair_timing_helper` of the stage `4_1_cts` (the setup and hold repair after the tree); the stage builds and legalises the tree only. The comparison is our tree at `cts_refine` (`post-cts.def`) against the tree of `4_1_cts` without repair; neither side has had a repair of the timing. These rows go to the target `orfs-from-sc-<kit>`. `--no-repair` needs `--to placement`. `--record` is refused with `--from` and with `--no-repair`, and a recorded run does not use the stage cache, so every row says what ran.
- **Kit.** sky130 is the ORFS platform `sky130hd`, ASAP7 the platform `asap7`. The runner refuses a platform whose Liberty files (`LIB_FILES`, compared by file name without `.gz`) or row site (`PLACE_SITE`) are not the kit's, so both flows time and place with the same library, and a kit that has no ORFS platform (`no_orfs_flow` of the kit data, ICS55) with the reason the kit data gives.

## Design configuration

The runner writes `config.mk` in the output folder with our inputs only, each with its reason as a comment:

| ORFS variable | Value |
| --- | --- |
| `PLATFORM` | `sky130hd` or `asap7` |
| `DESIGN_NAME` | the top module |
| `SYNTH_NETLIST_FILES` | our netlist (`--from placement`): ORFS "skips synthesis and uses the supplied netlist files" [@orfs-variables]; from the RTL, `SYNTH_HDL_FRONTEND = slang`, `VERILOG_FILES`, `VERILOG_INCLUDE_DIRS`, `VERILOG_DEFINES` and `SYNTH_SLANG_ARGS` of the variant |
| `SDC_FILE` | our SDC |
| `CORE_UTILIZATION` | the utilisation in percent (`50`) |
| `CORE_ASPECT_RATIO`, `CORE_MARGIN` | aspect ratio and core margin in um of our floorplan |
| `IO_PLACER_H`, `IO_PLACER_V` | the pin layers of our floorplan (below) |
| `CORNER` | `TC` on `asap7`, the TT Liberty files of the kit; the platform default is `BC` [@orfs-asap7-config] |
| `PWR_NETS_VOLTAGES`, `GND_NETS_VOLTAGES` | a run from the files of our flow: the supply nets of our DEF (`USE POWER`, `USE GROUND`: `VPWR` and `VGND`) with the voltages of the platform (`VDD 1.8` and `VSS 0.0` on `sky130hd`), so that the final report of `6_finish` finds the nets; the run refuses a DEF whose number of supply nets differs from the platform's |
| `GPL_KEEP_OVERFLOW` | `0` with `--no-repair` only: timing-driven global placement keeps no change of its own `repair_design` calls (below) |
| `NUM_CORES` | `--threads` (default: the physical cores of the host) |
| `WORK_HOME`, `OPENROAD_EXE`, `YOSYS_EXE`, `PYTHON_EXE` | the output folder and the tools of the shell |

Everything else comes from the platform `config.mk` or the defaults of ORFS. `make vars` (ORFS `flow/util/generate-vars.sh`) writes every variable after the Makefile resolved it; the command prints every one that the stage scripts or the platform Tcl files name, and every one of ours, with its source: our input, the platform `config.mk`, the ORFS default (`flow/scripts/variables.yaml`) or the ORFS Makefile. The list is kept as `settings.tsv`. A variable of ours that ORFS resolves to another value (a platform that assigns it with `=`) is refused, and so is a flow variable that is not ours but is set in the environment of the command, since it would replace the platform or ORFS value.

**Pin layers.** The kit data has two lists, `io_layers_horizontal` and `io_layers_vertical`, the layer of `IO_PLACER_H` and `IO_PLACER_V` of the platform `config.mk` of the pinned flow plus the next layer of the same direction that the platform power grid leaves free at the die edge (see the [floorplan page](/design/floorplan/floorplan-init/)): sky130 `met3` and `met2 met4`, ASAP7 `M4` and `M5 M7`. They are written as `IO_PLACER_H` and `IO_PLACER_V` (several layers separated by spaces), and our `floorplan.init` takes the same lists. `place_pins` takes one layer or a list per direction [@openroad-ppl].

## Stages

One `make --file=<SC_ORFS>/flow/Makefile DESIGN_CONFIG=config.mk FLOW_VARIANT=<variant> <targets>` per stage, run in the output folder under the hidden `bench corpus measure` (its own process, so the CPU time and peak memory are those of that stage only) with a wall time limit (7200 s; `--cpu-limit` sets it) and a memory cap (32 GiB; `--mem-cap`) per stage. ORFS runs each stage as its own OpenROAD process that reads the database of the stage before and writes its own, and its `do-` targets run a stage without checking dependencies [@orfs-makefile]; so one `make` call measures one stage. The time of a stage includes the start of `make`, the short OpenROAD run that ORFS makes for the header of each stage log, and the reading of the Liberty and LEF files.

| Stage | `make` targets | What ORFS does |
| --- | --- | --- |
| `1_yosys` | `do-yosys-canonicalize do-yosys` | Yosys reads the RTL of the variant with Slang and synthesises it with the ABC script of ORFS (with `--from placement` it copies our netlist) [@orfs-synth-preamble] |
| `1_synth` | `do-1_synth` | OpenROAD reads the netlist `1_2_yosys.v` with a copy of the SDC (`1_2_yosys.sdc`, which the runner writes as the Makefile of ORFS does), removes logic that reaches no output (`eliminate_dead_logic`) and writes `1_synth.odb` and the canonical `1_synth.sdc` |
| `2_1_floorplan` | `do-2_1_floorplan` | `initialize_floorplan -utilization -aspect_ratio -core_space -site` [@openroad-ifp], the platform tracks, `repair_tie_fanout`, then `repair_timing` with unbuffering, sizing and pin swaps unless `SKIP_FLOORPLAN_REPAIR_TIMING` [@orfs-floorplan] |
| `2_2_floorplan_macro` | `do-2_2_floorplan_macro` | macro placement (none in these designs) |
| `2_3_floorplan_tapcell` | `do-2_3_floorplan_tapcell` | tap cells of the platform script (`TAPCELL_TCL`) |
| `2_4_floorplan_pdn` | `do-2_4_floorplan_pdn do-2_floorplan do-2_floorplan.sdc` | the power grid of the platform script (`PDN_TCL`) |
| `3_1_place_gp_skip_io` | `do-3_1_place_gp_skip_io` | `global_placement -skip_io` [@openroad-gpl] |
| `3_2_place_iop` | `do-3_2_place_iop` | `place_pins` on the two pin layers [@openroad-ppl] |
| `3_3_place_gp` | `do-3_3_place_gp` | `remove_buffers`, `buffer_ports`, then timing-driven and routability-driven `global_placement` [@orfs-global-place] |
| `3_4_place_resized` | `do-3_4_place_resized` | `repair_design` [@orfs-resize] |
| `3_5_place_dp` | `do-3_5_place_dp do-3_place` | `detailed_placement` [@openroad-dpl], `improve_placement`, `optimize_mirroring` [@orfs-detail-place] |
| `3_5_place_dp` (no repair) | `do-3_5_place_dp`, variant `no_repair` | with `--no-repair`: the same detailed placement on the result of `3_3_place_gp` |
| `4_1_cts` | `do-4_1_cts do-4_cts` | clock tree synthesis and the timing repair of ORFS |
| `5_1_grt` | `do-5_1_grt` | global routing, then `repair_design` and `repair_timing` (setup) on the global route parasitics, each followed by an incremental global route, and `repair_antennas` |
| `5_2_route` | `do-5_2_route` | detailed routing, with the antenna repair iterations (`repair_antennas` and a further `detailed_route` while `check_antennas` finds violations) |
| `5_3_fillcell` | `do-5_3_fillcell do-5_route do-5_route.sdc` | filler cells; the routed database and its SDC |
| `6_finish` | `do-6_1_fill do-6_1_fill.sdc do-6_report` | `6_1_fill`: `density_fill` with `FILL_CONFIG` when `USE_FILL` is set, else a copy of the routed database; `6_report`: `final_report.tcl` writes `6_final.odb` and `6_final.sdc` and the final outputs (`6_final.def`, `6_final.v` and the reports) |

Timing-driven global placement calls `repair_design` at overflow thresholds to find the critical nets; with the default `-keep_resize_below_overflow 1.0` "all timing-driven iterations" keep its changes [@openroad-gpl]. `GPL_KEEP_OVERFLOW = 0` passes `0`, so every call is reverted, `3_3_place_gp` is a placement of the netlist without repair, and `3_4_place_resized` holds the whole `repair_design`. The placement without repair is ORFS's own stage: the runner copies `3_3_place_gp.odb` and `2_floorplan.sdc` of the variant `base` into the results folder of the variant `no_repair`, under the names that the detailed placement script loads (`3_4_place_resized.odb`, `2_floorplan.sdc`), and runs `do-3_5_place_dp` there.

**Stage cache.** The key of a stage is the key of the stage before it plus the name of the stage and the settings of `config.mk` that its part of the flow reads (`runner::stage_keys`, on `orfs_key`: the pinned flow scripts, the settings and, from `2_1_floorplan` on, the constraint text). The key of `1_yosys` also holds the contents of the sources and the headers they include, or of our netlist; a continued run holds the database it continues. The Yosys synthesis of ORFS does not read the constraint file, so the keys of `1_yosys` and `1_synth` leave its text out and a search over the period runs the Yosys half once. `1_synth` is not cached: it loads the constraint file and writes `1_synth.sdc` in canonical form, so what it leaves carries the period of its own run. A stage with an entry in `out/orfs-cache/<stage>-<key>/` is restored (its files in `results`, `logs`, `reports` and `stages`, and its measurement, which is that of the run that made it) and not run; an entry is written under a temporary name and renamed, and only for a stage that finished.

## Outputs

Under `<run folder>/orfs/` (the run folder is `out/corpus/<sweep>/<variant>`), cleared at the start of a run from `synth` or `placement`: `config.mk`, `settings.tsv`, the ORFS folders `results/` (the databases, netlists and SDC files of every stage), `logs/` (with the metrics JSON of the stages), `objects/` and `reports/`, `stages/` with the log and the measurement of each stage. `<run folder>/4_1_cts.def` is the DEF of the database of `4_1_cts`, written by `write_def`. The row has the output `clock_tree` for that DEF: per clock the register clock pins, the smallest, median and largest latency, the setup skew and the worst slew at the pins, and the clock buffers and their area, from the judge of the corpus (`front.rs`, needs `nix develop .#ref`; latency is the arrival at the register clock pin less the time of the source edge, so a register behind an inversion counts from the falling edge). A clock with no register clock pin has its pin count only. A run from the files of our flow also has `ours_clock_tree`: the same section for our `post-cts.def`, judged by the same judge in the same process under the same constraint file, so both trees are timed by one tool with one text. With `--no-repair`, `orfs-repair.def` (`base/3_5_place_dp.odb`) and `orfs-no-repair.def` (`no_repair/3_5_place_dp.odb`) are in the same folder. A run through `routing` also writes `route/`: `routed.def`, `netlist.v`, `flow.sdc` (the `5_route.sdc` of the flow) and the `OpenRCX` extraction `routed-openrcx.spef` (`extract_parasitics` with the `rcx_patterns.rules` of the platform), each as it is and compressed (`.zst`); the step is `6_2_route_export`.

The runner prints the settings and a row per stage (wall time, CPU time, `ru_maxrss` and the sampled peak of the resident sets, in MiB) and for each DEF of `--no-repair` the cell count and the half-perimeter wirelength in database units. The wirelength is one Tcl procedure over the database: the bounding box of the pin positions of every signal and clock net with two pins or more, an instance pin at the centre of the bounding box of its shapes in the instance (`getBBox`) and an I/O pin at the centre of its box. These are the pin positions of `sc-place`, so the number equals the wirelength of `place.check` on the same DEF. `cargo xtask bench place-eval` scores a DEF with the same procedure and the timer ([Placement scoring, method](/benchmarks/place-eval-method/)).

OpenROAD's global placement follows RePlAce [@replace19] and its legalisation Abacus [@abacus08]; neither is the algorithm of our own `place.global` or `place.legalize`.

**Routing metrics.** A run through `routing` reads the metric files of the stages (`logs/.../5_1_grt.json`, `5_2_route.json`) into the outputs `groute` and `droute` under the keys of our own outputs: `globalroute__global_route__wirelength` is `groute.run_wirelength_um` (OpenROAD adds one `GCell` side per straight run, as that key does), `globalroute__global_route__vias` is `groute.vias`, `detailedroute__route__wirelength` (um) is `droute.wire_dbu` after the conversion with the units of the DEF of the run, `detailedroute__route__vias` is `droute.vias` and `detailedroute__route__drc_errors` is `droute.violations`. The global-route overflow is not mapped: ORFS counts tracks and ours is um of demand over capacity. A stage that ran and lacks one of these numbers prints a note naming the key, and the key is absent.

## Gate

None. The command is the reference side of a comparison, not a pass or fail test.
