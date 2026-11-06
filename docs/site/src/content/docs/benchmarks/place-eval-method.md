---
title: Placement scoring, method
description: One scorer for placed designs, ours and the reference flow's alike, built on sc, with OpenROAD as an agreement check.
sidebar:
  order: 13
---

`cargo xtask bench place-eval` scores placed DEF files with `sc` itself, so our placement and the placements of the reference flow ([Reference placement, method](/benchmarks/ref-pnr-method/)) are measured by the same code. `--check-openroad` makes OpenROAD score the same files and compares every number. The comparison it serves is on the design page [Comparison with the reference flow](/design/placement/reference-comparison/).

## Command

`cargo xtask bench place-eval --def [NAME=]FILE ... --sdc FILE --kit sky130|asap7 [--check-openroad] [--out FILE] [--threads N] [--timeout S] [--mem-cap-gib G]`

Each `--def` is one placement; its name is `NAME`, or the file stem. All placements share the SDC and the kit. `--threads` is `run.threads` of `sc` (default: the physical cores of the host). Each scoring run has a wall time limit (default 1800 s) and a memory cap (default 8 GiB), and a cap above the memory available on the host is refused, as in `bench ref-pnr`. `sc` scoring needs `nix develop`; `--check-openroad` needs `nix develop .#ref`. Not part of CI.

## What `sc` measures

The release `sc` runs one flow per placement under the hidden `bench corpus measure`, which gives the wall time, the CPU time and the peak memory (`ru_maxrss` and the sampled sum of the resident sets) of the scoring:

| Step | Command | Gives |
| --- | --- | --- |
| `load` | `lib.load` | the compiled library of the kit |
| `def` | `io.read_def` | netlist, die, rows, I/O pins and placement, all from the file (build mode) |
| `constraints` | `io.read_sdc` | the SDC |
| `hpwl` | `place.check` (`require = report`) | `place.hpwl.dbu`: the half-perimeter wirelength of every net, a pin at the centre of the bounding box of its shapes in the instance, an I/O pin at the centre of its box |
| `write` | `io.write_def` | the design as `sc` holds it; its `COMPONENTS` give the cells |
| `report` | `timing.report` | setup WNS, TNS and violating endpoints, the `(total) all` row of `summary.txt` |
| `drc` | `timing.drc` (`nets = all`) | the pins above their transition limit, the drivers above their capacitance and fanout limits |

The two timing steps carry their own knobs, so the checkpoints of the other steps do not depend on them: `timing.wire = steiner` (the placement wire estimate of the timer: a Steiner tree per net on the placed pins), `timing.delay_calc = correlate` (delays from the Liberty tables) and the unit RC of the kit as `wire.signal_r_kohm_per_um`, `wire.signal_c_ff_per_um`, `wire.clock_r_kohm_per_um` and `wire.clock_c_ff_per_um`. The RC is the kit data of `bench/reference/synth.toml` (`wire_signal`, `wire_clock`), copied from the `setRC.tcl` of the pinned ORFS platform: on sky130 the signal wires are met1 and the clock wires met3 [@orfs-sky130hd-setrc], on ASAP7 the file gives both directly [@orfs-asap7-setrc]. Clocks are ideal: the SDC has no `set_propagated_clock`, and there is no clock tree.

Cells are every component; buffers are the cells whose Liberty cell has one input, one output whose `function` is that input, no `ff` or `latch` group, no clock gating and no `three_state`; `physical_only` counts the components with no Liberty cell (well taps); the area is the sum of the Liberty `area` of the others.

## The OpenROAD check

With `--check-openroad`, OpenROAD (`SC_OPENROAD`) runs one script per placement: `read_lef` of the `TECH_LEF` and `SC_LEF` of the platform `config.mk` (the RVT cells on `asap7`, the threshold of the kit), `read_liberty` of the Liberty files of the kit, `read_def`, `read_sdc`, `source` of the platform `setRC.tcl`, `set sta_recovery_removal_checks_enabled 0` (our timer does no recovery or removal check; the variable is OpenSTA's [@opensta-variables]), `estimate_parasitics -placement` (the estimate ORFS uses after placement [@orfs-resize]), then the wirelength procedure of `bench ref-pnr` and `sta::worst_slack_cmd max`, `sta::total_negative_slack_cmd max`, `sta::endpoint_violation_count max`, `sta::max_slew_violation_count`, `sta::max_capacitance_violation_count` and `sta::max_fanout_violation_count`, the counts that the ORFS metrics report prints [@orfs-report-metrics]. Before any run, the command refuses kit RC that is not the RC that the platform file gives `set_wire_rc -signal` and `-clock`, so both timers see one wire.

Each number is compared with a tolerance: it agrees when the difference is at most the absolute value, or the relative value times the OpenROAD number, whichever is larger.

| Number | Absolute | Relative | Gated |
| --- | --- | --- | --- |
| `hpwl_dbu` | 0.5 | 0 | yes |
| `cells` | 0 | 0 | yes |
| `wns_ns` | 0.01 ns | 3 % | yes |
| `tns_ns` | 0.1 ns | 2 % | yes |
| `violating_endpoints` | 2 | 1 % | yes |
| `transition_violations`, `capacitance_violations`, `fanout_violations` | 2 | 10 % | no |

The wirelength is a sum of exact half units on both sides and must be equal. The setup tolerances hold the largest difference measured on the four placements below (WNS 2.2 %, TNS 0.7 %, violating endpoints equal) with a margin. A gated number beyond its tolerance fails the command after the result file is written; the others are printed as `differs (not gated)`. The design rule counts are not gated because the two timers check different pins (below).

OpenROAD refuses the DEF that `io.write_def` writes for a design with vias in its special nets (`ODB-0126`, "VIA in special net is unsupported"), so `--check-openroad` fails on such a placement.

## Result file

One JSON file per call: `target/bench/place-eval/<UTC time>-place-eval-<kit>.json`, or `--out`. It has the kit, the SDC and its SHA-256, the commit, the threads, the wire RC, the load average at the start and the end, the OpenROAD version, the tolerances and one row per placement: name, DEF and its SHA-256, `hpwl_dbu`, `cells` (`cells`, `buffers`, `physical_only`, `area_um2`), `setup` (`wns_ns`, `tns_ns`, `violating_endpoints`), `drc` (`transition`, `capacitance`, `fanout`), the wall time, CPU time and peak memory of the scoring, and with the check the OpenROAD numbers and one `agreement` entry per number (both values, the difference, the tolerance and whether it agrees). The working folders with the flow, the scripts and the logs are under `out/place-eval/<UTC time>/<name>/`; the checkpoints and the written DEF are deleted.

## Results

serial_link.default on sky130, the four placements of the comparison: our flow (`bench corpus pnr`, `placed.def`), ORFS without and with `repair_design` (`bench ref-pnr`, `orfs-no-repair.def`, `orfs-repair.def`), and our placer (`place.global`, `place.legalize`, `place.detailed`) on the ORFS design of `3_2_place_iop` (its netlist, taps and pins). All four were made on 2026-11-06 with the tree of this page from the netlist and `flow.sdc` of one `bench corpus pnr` run, and scored with that SDC at 8 threads (load average 25 to 22 during the run, other jobs on the host).

| Placement | HPWL (dbu) | Cells | Buffers | Taps | Area (um^2) | WNS (ns) | TNS (ns) | Violating endpoints | Transition | Capacitance |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| Our flow | 303866065 | 12554 | 457 | 0 | 128062 | -7.358 | -8256.1 | 2255 | 1075 | 47 |
| ORFS without repair | 191365887.5 | 15042 | 693 | 3150 | 109962 | -28.562 | -18410.2 | 2556 | 6891 | 85 |
| ORFS with repair | 215521057.5 | 15229 | 880 | 3150 | 111810 | -5.863 | -6620.0 | 2038 | 103 | 7 |
| Our placer on the ORFS design | 212226280 | 14795 | 446 | 3150 | 119204 | -5.564 | -6396.8 | 2036 | 1036 | 39 |

No placement has a fanout violation (no fanout limit applies). Scoring took 0.6 s to 1.4 s of wall time and 1.5 s to 1.9 s of CPU time per placement, with a peak resident set of 108 to 130 MiB; OpenROAD took 1.2 s to 1.8 s and about 300 MiB.

OpenROAD on the same files:

| Placement | HPWL (dbu) | Cells | WNS (ns) | TNS (ns) | Violating endpoints | Transition | Capacitance |
| --- | --- | --- | --- | --- | --- | --- | --- |
| Our flow | 303866065 | 12554 | -7.454 | -8255.0 | 2255 | 1926 | 72 |
| ORFS without repair | 191365887.5 | 15042 | -28.153 | -18280.0 | 2556 | 9067 | 81 |
| ORFS with repair | 215521057.5 | 15229 | -5.734 | -6583.9 | 2038 | 53 | 2 |
| Our placer on the ORFS design | 212226280 | 14795 | -5.618 | -6381.2 | 2036 | 1572 | 34 |

The wirelength, the cells and the violating endpoints are equal on all four; WNS differs by 1.0 % to 2.2 % and TNS by 0.01 % to 0.7 %, from the two delay calculators and the two Steiner tree builders on the same unit RC. OpenROAD read the DEF of our placer on the ORFS design with `read_def -continue_on_errors`, which drops the vias of the special nets; the command itself does not pass that option.

The design rule counts differ for two reasons, measured on our flow by listing the pins of both (`report_check_types -max_slew -max_capacitance -violators`). Of the 1926 pins above their transition limit in OpenROAD, 885 are not in our list, 622 of them `RESET_B` pins of the reset trees: our timer gives no slew to a pin that no launch reaches (`TIM0716`, 2974 pins, here the nets from reset ports without an input delay) and does not check it, while OpenSTA propagates a slew to every pin. The other pins of both lists, and the 34 that only we list, are near the limit, where the two slew calculations decide differently. Of the 72 drivers above their capacitance limit in OpenROAD, the input ports `rst_ni` and `rst_reg_ni` are checked against the limit of their driving cell, which our timer does not check, and the rest are near the limit (a register output at 186.6 fF against 174.9 fF in OpenROAD is below it in ours).

## Gate

`--check-openroad` fails on a gated number beyond its tolerance. Without it the command is a measurement and has no gate.
