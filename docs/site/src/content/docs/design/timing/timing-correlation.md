---
title: Timing correlation references
---

## Decision

The slack correlation gate compares our timer with two external open-source tools, both built by nix and available only in `nix develop .#ref` (Linux only):

- **OpenSTA**, commit `b3e1b3989809e1c70f265a9e7be33438c3ebf8bf` (version 3.1.0), in `nix/opensta.nix`. Environment variable `SC_OPENSTA`; the binary is `$SC_OPENSTA/bin/sta`. GPL-3.0.
- **OpenROAD**, commit `6556255d82c707820dd400e9b8cf331b378b735e`, in `nix/openroad.nix`. Environment variable `SC_OPENROAD`; the binary is `$SC_OPENROAD/bin/openroad`. BSD-3-Clause; the OpenSTA copy in its `src/sta` is GPL-3.0.

The same shell also holds Yosys. Neither timing tool is in the default shell, so `cargo xtask ci` never builds them. Neither is linked: `cargo xtask bench` runs them as separate processes and reads their text output. `cargo xtask cache --gcroots --ref` keeps both in the nix store between garbage collections.

### The gate: `bench timing-correlate`

`nix develop .#ref -c cargo xtask bench timing-correlate [--design NAME] [--set NAME=VALUE]` (`xtask-stack/src/timing/`) runs on two corpus variants of sky130, `ibex.minimal` and `serial_link.default` (five clocks), with the netlist of the synthesis stage of the pinned OpenROAD-flow-scripts (`1_2_yosys.v`, run or restored from the stage cache) and the constraint file of that run. For each design the release `siliconcraft` runs `bench/flows/timing-correlate.toml` in `out/timing/<name>/`: `lib.load`, `io.read_verilog`, `io.read_sdc`, `io.write_verilog` (the netlist the references read, with our names), `timing.report` before placement in `correlate` mode with `timing.wire = none`; `floorplan.init` (utilisation 0.5, aspect ratio 1, 5 um margin, site `unithd`, I/O pins on `met2`; our choice for the benchmark), `place.global` from the centre, `place.legalize`, `place.detailed`, `place.check` (legal required), `io.write_def`, `io.write_spef` and `timing.report` after placement with `timing.wire = steiner`. Both timers read the constraint file of the ORFS run of each design.

A **correlation endpoint** is a flip-flop data pin or an output port that `siliconcraft` times; its value is the late (setup) slack, the worst of rise and fall. `timing.report` with one path per endpoint gives it for `siliconcraft`; the references print the late slack of every path end of `sta::find_timing_paths` (one per endpoint with a timing check or an output delay; the worst over the groups of an endpoint). Names are matched after the escape characters are dropped. Every correlation endpoint must have a slack in each reference, and `siliconcraft` must have the number of correlation endpoints stored in the limits. An endpoint that a reference times and `siliconcraft` does not correlate must be listed in the limits by name, with the kind `siliconcraft` gives it (`clock_gate`, `latch`), or `no_check` when it makes no check there; the list must match each reference exactly. So a change that makes `siliconcraft` stop timing an endpoint, or give it another kind, fails the run. The current designs have two such endpoints, both in `ibex.minimal`: the data pin of the enable latch of its clock gate (`latch`) and the enable pin of the `and2` of that gate, which `OpenSTA` checks against the gated clock and the timer does not (`no_check`, `TIM0514`). OpenSTA gives the reset pins of the recovery checks, which `siliconcraft` does not time, no path end, so they are not among them; the gate reads path ends, not `slack_max`.

Every correlation endpoint counts: the limits hold no exception for an endpoint that both timers time. A run fails on one endpoint beyond the limit and prints the first five of them, in a plain run and at each corner and side.

The three comparisons:

1. **Before placement.** OpenSTA reads our Verilog and the SDC, no parasitics. `siliconcraft` in `correlate` mode, lumped load, no wires. Every correlation endpoint must agree within 1 ps (`proposed` in the timing engine design, section 11).
2. **SPEF.** OpenSTA reads our Verilog, our SPEF and the SDC, so both timers see the same wires and the comparison measures delay calculation and propagation. Spearman's rho of the slacks must be at least 0.9 in `correlate` mode (the timing engine design, section 11), and the median absolute error is recorded. OpenSTA also writes the worst path of every endpoint (`report_checks -format json`); the delay of each stage (a cell input pin, its output pin and the next pin on the path, so the cell arc and the wire to that sink) is compared with the same stage on `siliconcraft`'s path of the same endpoint, by the wire length of the stage's net (wire capacitance over the mean unit capacitance, good to 3.5 percent on sky130). A `read_spef` warning, or a partially annotated driver, fails the run.
3. **Independent extraction.** OpenROAD reads the technology LEF and the LEF of every cell the netlist uses, the Liberty file, our placed DEF and the SDC, gets the platform unit RC of the kit (the rows `wire_signal` and `wire_clock`) for both directions with `set_wire_rc -signal` and `-clock` (converted to the library units with `sta::unit_scale`), builds its own trees and RC with `estimate_parasitics -placement -spef_file` and times them. Its slacks are compared with `siliconcraft` (wire model and delay calculation; Spearman's rho must be at least 0.9 here too) and with OpenSTA on our SPEF (the same delay calculation, so the difference is the wire model alone). Per net, its SPEF is compared with ours: the total wire capacitance (the sum of the capacitors) and the largest Elmore delay from the driver to a sink, with the library input capacitance of each cell sink (from OpenSTA) and none at a port. The run lists the 20 worst nets by the difference of the Elmore delay and the 20 worst by its relative difference.

The statistics:

- Spearman's rho is the Pearson correlation of the ranks of the two slack lists, tied slacks sharing the average of their ranks. The original paper (C. Spearman, 1904) is not held, so it is not cited. The statistic is a few lines in `xtask-stack/src/timing/stats.rs`; the crate `statrs` ranks with average ties but has no rank correlation, so it is not taken.
- The median of an even list is the mean of the two middle values; the 99th percentile is the nearest rank ($\lceil 0.99\, n \rceil$-th smallest).
- A relative error per net is $\lvert \mathrm{ours} - \mathrm{OpenROAD} \rvert / \mathrm{OpenROAD}$ over the nets in both files with a positive OpenROAD value; a net whose resistors do not form a tree from the driver to every sink has no Elmore delay and is counted.

The limits are in `bench/reference/timing.toml`. The rank correlations of `correlate` mode are not stored: with our SPEF and with OpenROAD's trees they must be at least the gate's 0.9. Comparison 1 has the 1 ps of the timing engine design. Every error limit is `proposed`: 10 percent above the value of a measured run, which the file lists next to it. `--set NAME=VALUE` passes a knob to every step of `siliconcraft` for a measurement and skips the limits, except a `wire.*` knob, which the run refuses: the wires of the gate are the platform rows, the same for both timers ([Delay calculation](/design/library-and-delay/delay-calculation/) has those measurements). The run writes the slacks of every endpoint and tool to `out/timing/<name>/endpoints.tsv`.

### SPICE: `bench spice`

`nix develop .#ref -c cargo xtask bench spice [--stages FILE] [--only TEXT] [--out DIR] [--no-opensta]` (`xtask-stack/src/spice.rs`) is the reference for single stages. A stage is a sky130_fd_sc_hd driver, its switching input with an edge and a slew, the other inputs at a rail, and one load: a capacitor, a pi, or the RC network of one net of a SPEF file (OpenROAD's `estimate_parasitics -placement` or our `io.write_spef`, cut unmodified), with the Liberty capacitance of each receiver pin for the edge at the sinks. The list is `bench/reference/spice/stages.toml`, with the SPEF cuts beside it and their source in its header. ngspice 45 (`SC_NGSPICE`, the nixpkgs of the flake) runs the transistor netlist of the cell and the tt models of `nfet_01v8` and `pfet_01v8_hvt` (`SC_SKY130_SPICE`, `nix/sky130-spice.nix`: `skywater-pdk-libs-sky130_fd_sc_hd` at the commit of `nix/sky130.nix` and `skywater-pdk-libs-sky130_fd_pr` at `29b55153fd9f4badef05a02667184b81789d1f61`), 1.8 V, 25 C, a linear input ramp of 0 to 100 percent in `slew / 0.6`, a time step of a twenty-thousandth of the run. The netlists have no layout parasitics, so each stage runs three references: the netlist as it is, with a series resistance at the output, and with every transistor `k` times in parallel (`m`; the models are binned by width, so the widths stay), the resistance and `k` found by a secant so that the slew on one capacitor of the total load equals the table to 0.2 percent (an error when 8 runs do not get there). Our side is `sc_timing::wire` on the same network (RC tree, pi model, the effective capacitance solve, the sink rule) and the ramp rule beside it; OpenSTA reads a design of the driver and its receivers with the net as SPEF and an input transition, and gives the arrival and slew at each pin. Each stage prints, per reference, the slew and delay on the capacitor, at the driver pin and at the sink with the largest slew of the third reference, both our sink rules fed that reference's driver slew (the step from the driver to the sink apart from the driver slew), and our side and OpenSTA's, and writes `rows.json`. Not part of CI. The results are on [Delay calculation](/design/library-and-delay/delay-calculation/).

## Evidence

### The corpus columns: `bench corpus synth`

The synthesis sweep of the [benchmark corpus](/benchmarks/corpus-method/) times each written netlist with our timer in `correlate` mode and with OpenSTA, with no wires, and records the setup path with the least setup slack of each (`setup_worst`), the setup endpoints, and for OpenSTA the recovery or removal path with the least slack apart (`async_worst`). OpenSTA reports one path per path group, and its group `asynchronous` holds the recovery and removal checks of the reset pins; our timer has no such check. The main column therefore compares setup checks only: taking the least slack over all groups compared a recovery check of OpenSTA (a data arrival at a `SETN` or `RESET_B` pin) with a setup path of ours on `cva6` and `pulp_c910`. The recovery column is compared with ours once our timer has the check.

Two cross columns time the worst setup endpoint of one timer in the other: ours (`correlate` mode) in OpenSTA with `report_checks -path_delay max -to <pin>`, and that of OpenSTA in our timer with `timing.paths` (`check = setup`, `count = 1`, `endpoint = <pin>`). A row disagrees when the relative delta (the difference of the two delays over the delay of the timer that chose the endpoint) is above 1e-3. The threshold is ours: setup paths of the corpus agree to 2e-5 (below), 1e-3 leaves room for the single-precision times of OpenSTA and its rounding, and a different path or a wrong arc is far above it.

TNS, WNS and the count of violating setup endpoints are compared at the clock period of the variant (`Variant::period_ps` of the manifest in ns: `period_ps.asap7` for ASAP7, `period_ps.sky130` for sky130; the harness period of 10 us fails nothing). Our timer resumes from the checkpoint after the netlist with the second constraint file (a second `io.read_sdc` in one flow is `TIM0214`); OpenSTA reads the second file over the first, which replaces the periods. Its numbers leave out the group `asynchronous`. Evidence from the sweeps of 2026-11-04 (`--jobs 1`, not recorded; delays in ns, `correlate` against OpenSTA):

| variant | setup path, ours / OpenSTA | relative delta | recovery path, OpenSTA | TNS at 1 ns, ours / OpenSTA | violating endpoints, ours / OpenSTA |
|---|---|---|---|---|---|
| `cva6` ASAP7 | 122.589 / 122.592 | 2.1e-5 | 103.858 | -1231041.9 / -1229597.6 | 28305 / 28287 |
| `cva6` sky130 | 527.698 / 527.584 | 2.2e-4 | 527.584 | -3678652.8 / -3671507.3 | 28794 / 28776 |
| `pulp_c910` ASAP7 | 38.3436 / 38.3430 | 1.5e-5 | 139.569 | -470066.2 / -467817.9 | 91888 / 91663 |

Both cross columns agree on every row, and each timer chose the same endpoint. The sky130 delta is the largest: the path runs through a reset net with 24389 sinks. TNS differs by 0.12 % (`cva6`) and 0.5 % (`pulp_c910`) and the counts of violating endpoints by 18 and 225: the two timers agree on the worst path and differ in the tail. OpenSTA counts 84 setup endpoints fewer than ours on `cva6` ASAP7 (31749 against 31833).

### Results

Measured with OpenSTA and OpenROAD at the commits above, on the netlist and constraint file of the ORFS synthesis stage of each design. Wires: the platform rows of `wire_signal` and `wire_clock` of `bench/reference/synth.toml` (`kit_wire`): signal 0.00120565 kOhm and 0.172375 fF per um, clock 0.000166281 kOhm and 0.214962 fF per um, in both directions. OpenROAD gets them with `set_wire_rc -signal` and `-clock`; the timer gets the same numbers as explicit rates (`wire.signal_r_kohm_per_um`, `wire.signal_c_ff_per_um`, `wire.clock_*`), no table of the kit by net length (the explicit rate already turns the table off; the step also sets `wire.signal_c_table = none` as a guard) and the detour factor 1 of the Steiner length. The flow file has no wire knob: `with_wire_knobs` puts them on the steps `spef` and `correlate` from `kit_wire`, and the run fails when the unit RC that `io.write_spef` reports differs from the platform row. Slacks and errors in ps.

| | `ibex.minimal` | `serial_link.default` |
|---|---|---|
| correlation endpoints | 2506 (one latch enable not compared) | 2490 |
| before placement, `correlate`: max abs error, median | 0.1634, 0.0003 | 0.0012, 0.0001 |
| our SPEF, `correlate`: rho, median abs error, max | 1.0000, 6.71, 29.28 | 0.9994, 2.03, 2378.92 |
| our SPEF, worst slack `sc` / OpenSTA | -21623.26 / -21618.78 | -6399.25 / -6392.73 |
| OpenROAD trees against `sc`: rho, median abs error | 0.9999, 117.97 | 0.9992, 5.80 |
| OpenROAD trees against OpenSTA on our SPEF: rho, median abs error | 0.9999, 130.58 | 0.9997, 7.00 |
| nets compared | 15331 (138 only in ours) | 9176 (36 only in ours) |
| wire capacitance, relative error: median, p99 | 0.0098, 0.1907 | 0.0103, 0.2033 |
| largest Elmore delay, relative error: median, p99 | 0.0168, 0.9497 | 0.0162, 0.5823 |

What the numbers show:

- **Before placement `siliconcraft` and OpenSTA agree** at every correlation endpoint within 1 ps. The input ports have a driving cell, and the arrival at a port gets the incremental delay of the driving cell due to the port load [@bc09, section 7.7.1, p. 213]. We read that as the cell's delay at the port load minus its delay at load 0 (our reading).
- **A clock that is used as data agrees too.** The generated clock `clk_slow` of `serial_link.default` sits on the output of the divider flop, which also drives the select of the output multiplexers of `slink_o[*]`. Both timers start these paths at the edge of `clk_slow` and add the delay of the cells between the flop and the multiplexer, although the clock is ideal; the data that the register launches with its master ends at the pin of the clock ([Timing graph](/design/timing/timing-graph/), section "Clock network"). Starting the clock there at its ideal arrival instead puts the 8 outputs 312 ps (`ss` 607 ps, `ff` 207 ps) above OpenSTA at setup.
- **After placement the rank correlation passes** (rho at least 0.9994). The SPEF median error is 6.71 ps on Ibex and 2.03 ps on the link. The remaining median difference to OpenROAD's trees (118 ps on Ibex, 5.8 ps on the link) is the wire model: OpenSTA on our SPEF against OpenSTA on OpenROAD's SPEF differ by 131 ps and 7.0 ps. It comes from nets with many sinks: on the nets with the most sinks (the reset, `if_id_pipe_reg_we`) the capacitance agrees (2452 against 2538 fF on `rst_ni`) and the largest Elmore delay of ours is 2 to 3 times that of OpenROAD's (8194 against 2814 ps on `rst_ni`), because the trees differ; the data nets and not the clock nets carry it, and the long paths of Ibex (21 ns) add the differences of many such nets.
- **The wires agree with OpenROAD** in capacitance (median relative error about 0.01). The p99 of the Elmore error is large on short nets, where a small difference in pin position dominates: the nets with the largest relative error have Elmore delays below 0.1 ps.
- **Endpoints only a reference times.** `ibex.minimal` has two: the latch enable `core_clock_gate_i.en_latch$_DLATCH_N_/D` (kind `latch`; the timer does not correlate latch data pins) and the enable pin `_17360_/A` of the and2 of the clock gate, which OpenSTA checks against the gated clock and the timer does not check (kind `no_check`; `TIM0514`). The list of the endpoints of a reference is the path ends of `sta::find_timing_paths`, not `sta::endpoints`: with a generated clock `sta::endpoints` also lists internal pins that have no check (the pin `_06658_/A` of the divider logic of the link), whose slack is that of the path through them.
- No net of either placed design reports a wire model fallback (`TIM0405` to `TIM0407`, `TIM0410`) or an effective-capacitance solve that did not converge in the default 8 steps (`TIM0409`).
- OpenSTA reads our SPEF with no warning and no partially annotated driver. The drivers without parasitics are the nets the timer gives no wire: ideal clock nets and inputs with no sink (336 on Ibex, 59 on the link).

### Facts of the tools at the pinned commits

- OpenSTA: `get_property <pin> slack_max` is the worst late slack of rise and fall, `INF` without a constraint; `sta::endpoints` lists the endpoints and, under a generated clock, internal pins without a check, so the gate reads `sta::find_timing_paths` (`-path_delay max -group_path_count 1000000 -endpoint_path_count 1 -unique_paths_to_endpoint`; the path end has `pin` and `slack`); `report_parasitic_annotation -report_unannotated` lists the drivers without parasitics; `get_lib_pins -of_objects` refuses a pin (`objects type 'Pin' is not a liberty cell`), so a cell pin's library pin is `get_lib_pins <ref_name>/<lib_pin_name>`; `get_nets -of_objects` refuses a port (`unsupported object type Port`). A net that is a bit of a bus whose name has brackets is only found in a SPEF when the brackets of the bus name are escaped and the bit is not (see [SPEF reader and writer](/design/formats-and-io/spef/)).
- OpenROAD: `read_lef` refuses `sky130_fd_sc_hd__tapvpwrvgnd_1.lef` (LEF 5.5 with a `WELLTAP` statement), so only the LEF files of the cells in use are read, and it warns (`ORD-2056`) that the other Liberty cells have no LEF master, which the harness allows. `estimate_parasitics -placement -spef_file` writes capacitance in `PF` and resistance in `KOHM`, joins each pin to its tree with a resistor of 1e-6 kOhm, and writes some resistors from a node to itself; the comparison drops those, as they carry no current.

## Stage bench

`cargo xtask bench timing-correlate --stages` times independent generated nets, one driver with its wire and loads each, on every side at once, so a term of a stage is compared in isolation and not through a design. The nets come from one seeded generator (`craft_testdata::stage_nets`): 288 nets of sky130 cells, six kinds of driver (a buffer, an inverter, a NAND2 with its second input tied high, a flop from its clock pin, an input port with an input transition, and an input port with a driving cell), four spreads of the sinks (a cluster near the driver, a cluster far away, a line and points over a box, from 5 um to 2 mm), 1 to 64 sinks that are input pins of gates of several sizes, and an input transition of 20, 80, 200 or 400 ps at the driver input. The nets are written as a DEF and an SDC and nothing generated is stored.

The sides are:

- the judge: OpenROAD on the DEF with the platform wire RC and `estimate_parasitics -placement`, the timer of the front judge;
- OpenROAD reading our SPEF (`io.write_spef`), so that the delay calculation (the timer against OpenSTA on the same wires) and the wire trees (OpenSTA on our wires against OpenSTA on its own) are separate columns;
- the timer in `correlate` mode with the Steiner wire, on the DEF read with the reader of `sc-io`;
- the stage as the buffering and repair steps ask for it: `StageCalc::driver_stage_detail` (`port_stage_detail` for a port) and `sc_buffer::tree::evaluate` of the one-stage tree.

Every value is the arrival and the slew of a pin: the driver delay is the arrival at its output less that at its input, the wire delay the arrival at the sink less that at the driver output. OpenSTA puts the incremental delay of the driving cell of a port into the arc to the sinks and has arrival 0 at the port, so both sides are given in that form for the nets of a port. The terms are the driver delay and slew, the wire delay and slew at each sink, the slew at the driver input and the path from the driver to the most critical sink. The medians and 95th percentiles of the absolute errors are limits in `bench/reference/timing.toml` (`[stages]`); a step that closes a gap lowers its limits.

The judge runs with `set_delay_calculator dmp_ceff_elmore`. OpenSTA of the pinned build uses that calculator when none is set (the bench runs the judge a second time with none set and fails unless every value has the same bits), so a newer build that changes its default shows up as a failure and not as a moved judge. The judge of the placed fronts (`bench corpus pnr`) pins the same calculator.

| Column (absolute error in ps, median / 95th percentile) | delay | driver slew | wire delay | sink slew | path |
|---|---|---|---|---|---|
| stage model against the timer | 3.5 / 298 | 1.8 / 44 | 5.3 / 243 | 36.9 / 648 | 5.4 / 203 |
| timer against OpenSTA on our SPEF | 0.9 / 159 | 4.0 / 66 | 0.4 / 110 | 8.0 / 102 | 6.4 / 169 |
| OpenSTA on our SPEF against OpenSTA on OpenROAD's trees | 0.6 / 33 | 0.3 / 44 | 2.0 / 28 | 1.9 / 77 | 0.5 / 43 |
| timer against the judge | 2.1 / 151 | 5.0 / 87 | 3.3 / 143 | 11.1 / 145 | 8.1 / 169 |

The driver slew error against the judge is also listed per class of driver (cell and size), the cost of a stage by the number of sinks, and `rows.json` has every value. The same nets, 23 of them, run in `crates/sc-timing/tests/it/stage_nets.rs`, which asserts the gap of the stage model to the timer per term and kind of driver.

The clock-tree column (`--clock-tree [NAME=]FILE`, the checkpoint of a design after `cts.build`) measures the stage model of the clock tree builder on the clock nets of a built tree, with no reference tool: the timer times the design with propagated clocks on the Steiner wires of the kit RC, and every net whose driver has a clock time (a buffer or clock gate from its clock input, or a clock port with no driving cell) is timed again as `cts.build` times it (`StageCalc::arc_stage_detail` on the clock wire, `ideal_stage_detail` at a port). Per stage, from the timer's slews at the driver input, it compares the terms of the generated nets; per register clock pin, the latency chained from the root with the model's own slews. The numbers are on [Tree building](/design/cts/tree-building/).

The wire metrics D2M [@alpert00d2m] and PERI [@kashyap04peri] are more accurate than Elmore on the far sinks of resistive trees. They do not bring the timer closer to a judge that uses Elmore, so they stay an extension point: the wire rule of a sink is one function of the timer, and a change of it is measured on this bench and on `bench spice`. Closed forms for repeaters [@bakoglu90; @bm85] give first guesses for spacing and size, never a score.

No maintained Rust crate gives the delay metrics of an RC tree (Elmore, D2M) or the effective capacitance of a driver: `cargo search` for the metric names, `effective capacitance`, `rc tree` and `interconnect delay moments` finds none. The code stays our own.

## Revisit when

- The driver slew rule of the effective capacitance model changes: the limits are then measured again (they were with the driver slew of the driving-point waveform).
- The placement estimate model of the timer (the length table, the detour factor and the via resistance) is gated against a reference: these references take the unit RC of the kit and the Steiner length, so they cannot check it (#2172).
- A newer OpenSTA or OpenROAD is needed for a command the pinned one lacks, or nixpkgs packages either at a version we can use.
