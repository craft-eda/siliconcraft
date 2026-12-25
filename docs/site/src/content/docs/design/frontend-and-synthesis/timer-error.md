---
title: Timer error at arithmetic nets
description: How far the first timer is from the placed timer at the operand and result nets of arithmetic regions, and the knob that carries the answer.
---

## Decision

`datapath.timer_error` is 0 ps on sky130 hd. The first choice of the adder architecture treats a region whose estimated slack is below minus this value as failing for sure. The value is the greatest pessimism of the first timer at an arithmetic role net (placed slack minus first slack, positive when the first timer is too slow), and the first timer is never too slow at these nets: on the same netlist its greatest pessimism over 8725 role nets is -38.3 ps. A call "surely failing" at an estimated slack below 0 is therefore right on all the data. The knob is in the knob reference with this page as its source. A kit with its own measurement sets its own value in kit data (`datapath_timer_error_ps` of the library entry in `bench/reference/synth.toml`). A kit with none has no value: the lookup is an error that names the kit and the command that measures it. ASAP7 has none yet.

The value bounds one direction. In the other direction the first timer is far too fast at these nets: its slack is 1.9 ns above the placed slack at the median and 4.8 ns at the 99th percentile. A region that the first timer calls met can fail by that much, so a call "surely met" would need a tolerance of the other sign; no choice depends on one. The value is a bound on the data, not a measured rate of wrong calls (see "What it does not show").

## What is measured

**The first timer** is the timer of the stage `datapath`: the delay of each arc at its gain, an ideal buffer tree on a net above the gain target, no wire, the constraints of the design (model `gain_line.none.ideal_tree` of `bench timing-correlate --predict`).

**The placed timer** is the timer of the flow: NLDM tables, the Steiner wires of the placement, the kit RC, ideal clocks, the same constraints.

**Both read the same netlist.** The netlist is the last placed netlist of the run (step `front_grt`): sized and buffered by the setup repairs, legal. The first timer is run on that checkpoint itself, so every pin has the same name and the same cell on both sides and the difference is the timer. This is the record `same_netlist` of a design. An earlier form of the measurement read the first timer on the netlist of the step `remap` and the placed timer on `front_grt`. It gave a greatest pessimism of 1431.8 ps, which is not a timer error (see below).

**A role net** is an operand net (`A`, `B`, `Cin`, `FuseA`, `FuseB`) or a result net (`Sum`, `Cout`) of a datapath region, read at its driver pin. Role nets of memory reads are left out. A sample is a role net whose driver pin both sides have, with a finite arrival and slack on both.

**The error** at a net is the first timer minus the placed timer, for the arrival (the later edge) and for the slack (the worse edge).

**The designs** are `cv32e40p.default` and `spi_host.default`, sky130 hd, the flow of `bench corpus pnr --front-at`. They are outside the three designs of the paired fronts (`ibex.minimal`, `cvfpu.fp32_fma`, `serial_link.default`). Each runs at a loose period (its synthesis period of `rtl-bench-periods.toml`: 14000 ps and 11000 ps) and at three tighter ones, each the period before it less the least slack the first timer gave a role net there, less 300 ps (a choice, not a measurement): 10891, 10267 and 9716 ps for `cv32e40p.default` and 10479, 8773 and 8126 ps for `spi_host.default`. The timing remap closes the first timer's slack again at each period, so the first timer's least role slack stayed above zero (976 to 5049 ps on the last netlist; 136 to 2809 ps on the `remap` netlist), and the run's worst slack at `front_grt` was met at every point.

## Result

Pooled over the eight points (8725 role nets, 5198 operand and 3527 result), the first timer on the last netlist against the placed timer on it, in ps unless marked:

| | p50 | p90 | p95 | p99 | max |
| --- | --- | --- | --- | --- | --- |
| slack error, absolute | 1861.2 | 2862.0 | 3708.9 | 4778.1 | 5331.1 |
| slack pessimism | -1861.2 | -616.3 | -360.1 | -118.8 | -38.3 |
| slack pessimism per ps of arrival | -1.144 | -0.372 | -0.297 | -0.182 | -0.086 |
| arrival error, absolute | 501.2 | 1603.9 | 1894.5 | 2443.0 | 4062.6 |

The pessimism is below zero for every net, in every design and period, so the tolerance of every quantile is 0 and no net is above it. The rank correlation of the size of the slack error with the placed arrival is 0.29.

## How the form and the quantile are decided

The rules have no threshold; each is a count on the data. The tolerance of a quantile is its value of the pessimism, or 0 when that is negative.

1. **Quantile.** The least quantile of the grid (p50, p90, p95, p99, max) at which no net of any design has a pessimism above the tolerance of the pooled set: p50, since no net has any.
2. **Form.** Each design is held out in turn and its nets are counted against the tolerance of the other design, at the maximum. The form with fewer nets above is the one that carries over. Both forms count 0, and the tie goes to the absolute form, which is the unit of the knob.

## Why the first reading was 1431.8 ps

The 20 role nets with the greatest pessimism in the first form of the measurement (first timer on `remap`, placed timer on `front_grt`) were checked one by one. Every one is the same net in both readings (same driver pin name, same cell, same fanout, the role resolves to the same driver in both region records), has no buffer split, and has the same constraints (both timers read the checkpoint's constraints). What differs is the arrival, or the required time, which the later steps changed upstream or downstream of the net: the setup repair resized and buffered the paths around it. A net of `spi_host.default` at 11000 ps (`g2134/Y`) shows it: the first timer gives an arrival of 8399 ps on the `remap` netlist and 5761 ps on the last netlist, the placed timer 6900 ps on the last one. The required time of the same net is 10017, 10032 and 9949 ps. The first timer is 1139 ps faster than the placed timer on the same netlist, and 1499 ps slower than it on the older netlist.

So the 1431.8 ps was the change of the netlist, not an error of the timer, and the class of all 20 is the same: a different circuit around the net (not a pairing bug, not a constraint mismatch, not a timer error). Reading the first timer on the netlist that the placed timer reads removes it by construction, with no exclusion list. Of the 9369 role rows of the first form, 102 have a positive pessimism; on the same netlist none has.

## What it does not show

- **No call was made.** The first timer gave no role net a slack below zero at any of the eight points, so no net was called failing and `wrong/called` is 0/0 at every quantile. The value is a bound on the data, not a measured rate of wrong calls. A design where arithmetic is the critical path would test it.
- **Two designs.** A third design with a net where the first timer is too slow would raise the value. The held-out count is 0 for both forms here, with two designs.
- **A sized estimate only.** The value holds for a first timer read on a sized netlist, which is how the first choice ranks its candidates (each is sized by logical effort first). On the unsized netlist of the step `remap` the first timer was up to 1431.8 ps too slow (above); a call made on an unsized estimate needs that margin, not this value.
- **One direction.** The first timer is far too fast, 1.9 ns at the median. This page gives no tolerance for that direction.

## What would change it

- More designs or a second kit with a net where the first timer is too slow: the value rises (the command is `cargo xtask bench timing-correlate --predict --design <name> --record`; the points are listed in `ROLE_DESIGNS` of `xtask-stack/src/timing/predict.rs`).
- A change of the first timer (a wire model or buffer trees in the step model): the error changes in size and sign, and the value with it.

## Where it is

- Measurement: `bench timing-correlate --predict`, the role-net part of `xtask-stack/src/timing/role_error.rs`; the role nets are read by `sc_cmd_timing::predict`. Records go to `bench/results/timing-predict/` (keys `timing_predict.*.role.*` and `timing_predict.pooled.*.role.*` in `bench/metrics.toml`; the same-netlist reading has the design name with `_same_netlist`). `rows-role-*.jsonl` in `out/timing/predict/<design>@<period>/` has both sides of every role net: names, cells, fanout, arrival, required and slack.
- Kit value: `datapath_timer_error_ps` of `library.sky130_hd` in `bench/reference/synth.toml`, read by `pulp::kit::datapath_timer_error_ps`; the knob default equals it (a test).
- Tests: the fixture with a known error and the exception, decision and key tests of `role_error.rs`; the kit tests of `pulp/kit.rs`.
