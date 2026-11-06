---
title: Timing correlation references
---

## Decision

The slack correlation gate compares our timer with two external open-source tools, both built by nix and available only in `nix develop .#ref` (Linux only):

- **OpenSTA**, commit `b3e1b3989809e1c70f265a9e7be33438c3ebf8bf` (version 3.1.0), in `nix/opensta.nix`. Environment variable `SC_OPENSTA`; the binary is `$SC_OPENSTA/bin/sta`. GPL-3.0.
- **OpenROAD**, commit `6556255d82c707820dd400e9b8cf331b378b735e`, in `nix/openroad.nix`. Environment variable `SC_OPENROAD`; the binary is `$SC_OPENROAD/bin/openroad`. BSD-3-Clause; the OpenSTA copy in its `src/sta` is GPL-3.0.

The same shell also holds the reference synthesis tools (see [Reference synthesis](/design/frontend-and-synthesis/reference-synthesis/)). Neither timing tool is in the default shell, so `cargo xtask ci` never builds them. Neither is linked: `cargo xtask bench` runs them as separate processes and reads their text output. `cargo xtask cache --gcroots --ref` keeps both in the nix store between garbage collections.

`cargo xtask bench ref-tools` is the smoke test. Both tools read the sky130 Liberty file and a netlist of one buffer, time the path from the input to the output against a virtual clock, and must print the same setup slack, a positive one equal to the expected 9.948 ns.

### The gate: `bench timing-correlate`

`nix develop .#ref -c cargo xtask bench timing-correlate [--design NAME] [--set NAME=VALUE]` (`xtask-stack/src/timing/`) runs on the [pinned designs](/design/frontend-and-synthesis/pinned-designs/), after `bench ref-synth --design` has written their netlists. For each design the release `sc` runs `bench/flows/timing-correlate.toml` in `out/timing/<name>/`: `lib.load`, `io.read_verilog`, `io.read_sdc`, `io.write_verilog` (the netlist the references read, with our names), `timing.report` before placement in `correlate` mode with `timing.net_model = lumped` and `timing.wire = none`, and in `estimate` mode; `floorplan.init` (utilisation 0.5, aspect ratio 1, 5 um margin, site `unithd`, I/O pins on `met2`; our choice for the benchmark), `place.global` from the centre, `place.legalize`, `place.detailed`, `place.check` (legal required), `io.write_def`, `timing.write_spef` and `timing.report` after placement with `timing.wire = steiner` in both delay modes and in `correlate` mode with the `lumped` net model. Both timers read the pinned SDC of each design.

A **correlation endpoint** is a flip-flop data pin or an output port that `sc` times; its value is the late (setup) slack, the worst of rise and fall. `timing.report` with one path per endpoint gives it for `sc`; the references print `get_property <pin> slack_max` for every pin of `sta::endpoints`, which is the worst of rise and fall and `INF` for an endpoint without a constraint. Names are matched after the escape characters are dropped. Every correlation endpoint must have a slack in each reference, and `sc` must have the number of correlation endpoints stored in the limits. An endpoint that a reference times and `sc` does not correlate must be listed in the limits by name, with the kind `sc` gives it (`clock_gate`, `latch`); the list must match each reference exactly. So a change that makes `sc` stop timing an endpoint, or give it another kind, fails the run. Ibex has one such endpoint, the enable of its clock gate. OpenSTA gives the reset pins of the recovery checks, which `sc` does not time, no finite `slack_max`, so they are not among them. Neither does it time the 8 first flops of the FIFO's synchronisers, which only the other, asynchronous clock reaches and `sc` leaves untimed (`TIM0510`): they are in neither list, and if a reference started to time them, the run would fail on them by name.

The three comparisons:

1. **Before placement.** OpenSTA reads our Verilog and the SDC, no parasitics. `sc` in `correlate` mode, lumped load, no wires. Every correlation endpoint must agree within 1 ps (`proposed` in the timing engine design, section 11). The same run gives the error of `estimate` mode.
2. **SPEF.** OpenSTA reads our Verilog, our SPEF and the SDC, so both timers see the same wires and the comparison measures delay calculation and propagation. Spearman's rho of the slacks must be at least 0.9 in `correlate` mode (the timing engine design, section 11), and the median absolute error is recorded, also for `estimate` mode and for `correlate` mode with the `lumped` net model. OpenSTA also writes the worst path of every endpoint (`report_checks -format json`); the delay of each stage (a cell input pin, its output pin and the next pin on the path, so the cell arc and the wire to that sink) is compared with the same stage on `sc`'s path of the same endpoint, by the wire length of the stage's net (wire capacitance over the mean unit capacitance, good to 3.5 percent on sky130). A `read_spef` warning, or a partially annotated driver, fails the run.
3. **Independent extraction.** OpenROAD reads the technology LEF and the LEF of every cell the netlist uses, the Liberty file, our placed DEF and the SDC, gets our unit RC for both directions with `set_wire_rc -signal` and `-clock` (converted to the library units with `sta::unit_scale`), builds its own trees and RC with `estimate_parasitics -placement -spef_file` and times them. Its slacks are compared with `sc` (wire model and delay calculation; Spearman's rho must be at least 0.9 here too) and with OpenSTA on our SPEF (the same delay calculation, so the difference is the wire model alone). Per net, its SPEF is compared with ours: the total wire capacitance (the sum of the capacitors) and the largest Elmore delay from the driver to a sink, with the library input capacitance of each cell sink (from OpenSTA) and none at a port. The run lists the 20 worst nets by the difference of the Elmore delay and the 20 worst by its relative difference.

The statistics:

- Spearman's rho is the Pearson correlation of the ranks of the two slack lists, tied slacks sharing the average of their ranks. The original paper (C. Spearman, 1904) is not held, so it is not cited. The statistic is a few lines in `xtask-stack/src/timing/stats.rs`; the crate `statrs` ranks with average ties but has no rank correlation, so it is not taken.
- The median of an even list is the mean of the two middle values; the 99th percentile is the nearest rank ($\lceil 0.99\, n \rceil$-th smallest).
- A relative error per net is $\lvert \mathrm{ours} - \mathrm{OpenROAD} \rvert / \mathrm{OpenROAD}$ over the nets in both files with a positive OpenROAD value; a net whose resistors do not form a tree from the driver to every sink has no Elmore delay and is counted.

The limits are in `bench/reference/timing.toml`. The rank correlations of `correlate` mode are not stored: with our SPEF and with OpenROAD's trees they must be at least the gate's 0.9. Those of `estimate` mode, far from the references because estimate mode clamps the gain to the fit range, so a driver outside it (an unsized, overloaded gate) is optimistic; optimisation is what brings such drivers back in range, are held against regression: `proposed`, 0.02 below the measured value, which the file lists next to it. Comparison 1 has the 1 ps of the timing engine design. Every error limit is `proposed`: 10 percent above the value of a measured run, which the file lists next to it. `--set NAME=VALUE` passes a knob to every step of `sc` for a measurement and skips the limits ([Delay calculation](/design/library-and-delay/delay-calculation/) has those measurements). The run writes the slacks of every endpoint and tool to `out/timing/<name>/endpoints.tsv`, and for the endpoint where `estimate` is most optimistic it prints the arcs of its path whose delay differs most between the two modes.

## Evidence

### The corpus columns: `bench corpus synth`

The synthesis sweep of the [benchmark corpus](/benchmarks/corpus-method/) times each written netlist with our timer in both delay modes and with OpenSTA, with no wires, and records the setup path with the least setup slack of each (`setup_worst`), the setup endpoints, and for OpenSTA the recovery or removal path with the least slack apart (`async_worst`). OpenSTA reports one path per path group, and its group `asynchronous` holds the recovery and removal checks of the reset pins; our timer has no such check. The main column therefore compares setup checks only: taking the least slack over all groups compared a recovery check of OpenSTA (a data arrival at a `SETN` or `RESET_B` pin) with a setup path of ours on `cva6` and `pulp_c910`. The recovery column is compared with ours once our timer has the check.

Two cross columns time the worst setup endpoint of one timer in the other: ours (`correlate` mode) in OpenSTA with `report_checks -path_delay max -to <pin>`, and that of OpenSTA in our timer with `timing.paths` (`check = setup`, `count = 1`, `endpoint = <pin>`). A row disagrees when the relative delta (the difference of the two delays over the delay of the timer that chose the endpoint) is above 1e-3. The threshold is ours: setup paths of the corpus agree to 2e-5 (below), 1e-3 leaves room for the single-precision times of OpenSTA and its rounding, and a different path or a wrong arc is far above it.

TNS, WNS and the count of violating setup endpoints are compared at the clock period of the variant (`asap7_period_ps` of the manifest, in ns, so 1 ns for both kits; the harness period of 10 us fails nothing). Our timer resumes from the checkpoint after the netlist with the second constraint file (a second `io.read_sdc` in one flow is `TIM0214`); OpenSTA reads the second file over the first, which replaces the periods. Its numbers leave out the group `asynchronous`. Evidence from the sweeps of 2026-11-04 (`--jobs 1`, not recorded; delays in ns, `correlate` against OpenSTA):

| variant | setup path, ours / OpenSTA | relative delta | recovery path, OpenSTA | TNS at 1 ns, ours / OpenSTA | violating endpoints, ours / OpenSTA |
|---|---|---|---|---|---|
| `cva6` ASAP7 | 122.589 / 122.592 | 2.1e-5 | 103.858 | -1231041.9 / -1229597.6 | 28305 / 28287 |
| `cva6` sky130 | 527.698 / 527.584 | 2.2e-4 | 527.584 | -3678652.8 / -3671507.3 | 28794 / 28776 |
| `pulp_c910` ASAP7 | 38.3436 / 38.3430 | 1.5e-5 | 139.569 | -470066.2 / -467817.9 | 91888 / 91663 |

Both cross columns agree on every row, and each timer chose the same endpoint. The sky130 delta is the largest: the path runs through a reset net with 24389 sinks. TNS differs by 0.12 % (`cva6`) and 0.5 % (`pulp_c910`) and the counts of violating endpoints by 18 and 225: the two timers agree on the worst path and differ in the tail. The `estimate` mode has a setup path of 5.18 ns on `cva6` ASAP7 against 122.6 ns of `correlate`, the clamp of the gain described on the [delay calculation](/design/library-and-delay/delay-calculation/) page. OpenSTA counts 84 setup endpoints fewer than ours on `cva6` ASAP7 (31749 against 31833).

### Results

The pinned netlists of Yosys 0.70, OpenSTA and OpenROAD at the commits above, `sc` at the commit that adds these numbers (the run prints it). Unit RC of all routing layers of `sky130_fd_sc_hd__nom.tlef` (`wire.signal_layer_range` unset): horizontal 0.000356 kOhm and 0.0861 fF per um, vertical 0.0254 kOhm and 0.0805 fF per um. Slacks and errors in ps.

| | `ibex-small` | `cdc-fifo-gray` |
|---|---|---|
| correlation endpoints | 2481 (one clock gate enable not compared) | 108 (8 synchroniser flops not timed) |
| before placement, `correlate`: max abs error, median | 0.0042, 0.0007 | 0.0008, 0.0000 |
| before placement, `estimate`: rho, median abs error | 0.9963, 674.42 | 0.9966, 416.83 |
| our SPEF, `correlate`: rho, median abs error, max | 1.0000, 146.44, 310.42 | 0.9998, 0.93, 6.78 |
| our SPEF, worst slack `sc` / OpenSTA | -5100.70 / -5377.32 | -450.94 / -451.37 |
| our SPEF, `correlate` with `lumped`: rho, median abs error | 0.9999, 421.82 | 0.9990, 18.73 |
| our SPEF, `estimate`: rho, median abs error | 0.9880, 3268.14 | 0.9479, 594.68 |
| OpenROAD trees against `sc`: rho, median abs error | 0.9998, 245.09 | 0.9944, 5.08 |
| OpenROAD trees against OpenSTA on our SPEF: rho, median abs error | 0.9998, 92.26 | 0.9939, 3.14 |
| nets compared | 14173 (2 only in ours) | 318 |
| wire capacitance, relative error: median, p99 | 0.0113, 0.1966 | 0.0102, 0.1165 |
| largest Elmore delay, relative error: median, p99 | 0.0313, 3.0039 | 0.0237, 0.7949 |

What the numbers show:

- **Before placement `sc` and OpenSTA agree** at every correlation endpoint, within 0.0042 ps. The input ports have `set_driving_cell sky130_fd_sc_hd__buf_2`, and the arrival at a port gets the incremental delay of the driving cell due to the port load [@bc09, section 7.7.1, p. 213]. We read that as the cell's delay at the port load minus its delay at load 0 (our reading). Adding the whole delay made every input-to-register endpoint of the FIFO 82.87 ps pessimistic.
- **After placement the rank correlation passes** with rho 1.0000 (Ibex) and 0.9998 (FIFO). The FIFO error is small (median 0.93 ps). On Ibex `sc` is optimistic at most endpoints, by a median of 146 ps: the delay calculation, not the wires, since OpenROAD's trees and ours, both timed by OpenSTA, differ by a median of 92.3 ps. The netlist has long chains of `clkbuf_1` and `buf_1` cells that each drive about 50 fF; the driver slew of our `ceff` model on such a net is the rule of [Delay calculation](/design/library-and-delay/delay-calculation/) (the table slew at the effective capacitance scaled by the driving-point waveform); with the table slew at the effective capacitance alone the median error is 263 ps on Ibex and 5.60 ps on the FIFO. With `lumped` load `sc` is pessimistic instead, by a median of 422 ps.
- **The estimate is far off** on Ibex (median 674 ps before placement, 3.3 ns after) and on the FIFO (417 and 595 ps): the gain clamp of `estimate` on unbuffered nets of up to 84 sinks: estimate mode clamps the gain to the fit range, so a driver outside it (an unsized, overloaded gate) is optimistic; optimisation is what brings such drivers back in range (the numbers are on the delay calculation page).
- **The wires agree with OpenROAD** in capacitance (median relative error 0.0113 on Ibex). The p99 of the Elmore error is large (3.00 on Ibex) only on very short nets: the 20 worst nets by relative error all have Elmore delays below 0.03 ps, where a small difference in pin position or in the split between the directions dominates. By absolute difference the worst nets are the reset net (39.0 against 42.2 ns on Ibex) and nets and output port nets of 20 to 65 fF, where the capacitance agrees and the trees do not (`data_addr_o[19]`: 107.4 against 37.7 ps), which the run lists. The Elmore delay is not the dominant error (that is the delay calculation above), so no D2M model is added.
- No net of either placed design reports a wire model fallback (`TIM0405` to `TIM0407`, `TIM0410`) or an effective-capacitance solve that did not converge in the default 8 steps (`TIM0409`).
- OpenSTA reads our SPEF with no warning and no partially annotated driver. The drivers without parasitics are the nets the timer gives no wire: the clock nets, which are ideal (FIFO: `src_clk_i`, `dst_clk_i`), and on Ibex also inputs with no sink (346 drivers in all). Two Ibex output port nets that are tied to a constant (`ram_cfg_icache_tag_o[1]`, `lockstep_cmp_en_o[3]`) are in our SPEF and not in OpenROAD's.

### Facts of the tools at the pinned commits

- OpenSTA: `get_property <pin> slack_max` is the worst late slack of rise and fall, `INF` without a constraint; `sta::endpoints` lists the endpoints; `report_parasitic_annotation -report_unannotated` lists the drivers without parasitics; `get_lib_pins -of_objects` refuses a pin (`objects type 'Pin' is not a liberty cell`), so a cell pin's library pin is `get_lib_pins <ref_name>/<lib_pin_name>`; `get_nets -of_objects` refuses a port (`unsupported object type Port`). A net that is a bit of a bus whose name has brackets is only found in a SPEF when the brackets of the bus name are escaped and the bit is not (see [SPEF writer](/design/formats-and-io/spef-writer/)).
- OpenROAD: `read_lef` refuses `sky130_fd_sc_hd__tapvpwrvgnd_1.lef` (LEF 5.5 with a `WELLTAP` statement), so only the LEF files of the cells in use are read, and it warns (`ORD-2056`) that the other Liberty cells have no LEF master, which the harness allows. `estimate_parasitics -placement -spef_file` writes capacitance in `PF` and resistance in `KOHM`, joins each pin to its tree with a resistor of 1e-6 kOhm, and writes some resistors from a node to itself; the comparison drops those, as they carry no current.

## Revisit when

- The driver slew of `ceff` or the estimate model changes: the limits are then measured again (they were with the driver slew of the driving-point waveform).
- Routing exists: extraction from routed geometry checks the wire model and `wire.signal_layer_range` itself, which these references cannot, since they get our unit RC.
- A newer OpenSTA or OpenROAD is needed for a command the pinned one lacks, or nixpkgs packages either at a version we can use.
