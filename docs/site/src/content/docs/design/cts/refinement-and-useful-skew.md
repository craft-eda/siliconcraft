---
title: Refinement and useful skew
description: The tuning passes against the timer, the skew scheduler, hold repair and clock gates.
---

## Decision

`cts.refine` brings the sinks of a built or adopted tree to their scheduled latency (the tracking error down), with the timer in propagated mode as the truth: buffer sizing, relocation, repeaters and sizing for area, in the published tuning order, sizing first and top down [@contango10; @lkm10]. A model of each net on the timer's tables and wire model proposes the moves; the timer decides on each pass and the best state within the bounds is kept. Useful skew is scheduled before the tree is built [@held03]: `cts.schedule` writes target offsets, `cts.build` builds to them and `cts.refine` tunes to them. Refinement to zero-skew targets is built; the schedule, detours and delay buffers are the design the code follows.

```mermaid
flowchart TD
  sch["cts.schedule on ideal clocks"] -->|"target offsets"| ann["Latency annotation table"]
  ann -->|"sink offsets"| bld["cts.build"]
  bld --> ref["cts.refine"]
  adp["cts.adopt"] --> ref
  ann -->|"targets"| ref
  ref --> p1["Sizing for latency, top down"]
  p1 --> p2["Relocation toward the loads"]
  p2 --> p3["Repeaters on slow nets"]
  p3 --> p4["Sizing for area"]
  p4 --> cost{"Timer: latency down, bounds kept?"}
  cost -->|"yes"| keep["Keep, record best state"]
  cost -->|"no"| undo["Undo the pass"]
  keep --> opt["opt.*: hold repair, concurrent clock and data"]
```

## Refinement

`cts.refine` runs on the trees of the clock tree record, built by `cts.build` or adopted by `cts.adopt`. A tree below a clock gate is hung under its gate, so the latencies and the skew of a clock are those of all its sinks. The timer runs in propagated mode on the Steiner wire model whatever `timing.clocks` and `timing.wire` say (note `CTS0016`); one timer and one parasitics estimator serve the whole command. At the input pin of every node the timer gives the latency and slew of the clock (`Timer::clock_pin_times`: source plus network latency, so a generated clock counts from its master's source and the clocks that meet at a pin share one reference); a register counts at the edges it is clocked at.

**The net model.** A pass decides the children of each net (the loads of one driver) from the root down, the nets of one level in parallel. For a choice of cell and place per buffer child, the stage of the driver and of each changed child are estimated with the shared stage model of `sc-buffer` (the timer's tables at the input slew of each edge, its Steiner wire model on the unit RC of the clock nets, the wire delay and slew at each sink at the thresholds of the sink's own pin, per edge: `StageModel::stage_detail_edges`; a port root is an ideal source, `StageModel::ideal_stage_detail`), and the latency below each child is the measured one plus the change the model gives, per edge: the driver's delay, the wire to the child, the child's own delay at its new input slew, the wires to its loads, and for a buffer load the change of its delay with its input slew (a slope per cell from the model). Slews are the measured ones plus the change the model gives, per edge. The prediction of a level is carried down to the levels below it, so one pass decides every level against the same timer values. Subtrees below the loads of a child are taken as measured.

**The passes,** in each round:

1. Sizing for latency: per net the single change of one child's cell that lowers the latest latency below the net most, again until none does. A move may not leave a subtree earlier than the latency the model predicts for the pass less the skew bound, unless it was earlier already.
2. Relocation: each buffer at the best of `cts.refine.relocate_points` places on the way to the place that puts its output pin at the centroid of its loads, under the same floor. This rule is ours; the issue that asks for it names no published source.
3. Repeaters (off by default, below): each net through the van Ginneken dynamic program of `sc-buffer` [@vanginneken90; @lillis96] with the clock cells, the slew limits of its stages [@tellez97] and the required time of each load the negative of the latency below it, so its objective is the smallest latency below the net; the buffers are kept where the program with the cells beats the program without buffers.
4. Sizing for area: per net, the largest buffers first, the smallest cell that keeps every child within its share of the slack to the latest latency and within the slew and capacitance limits, and leaves no child earlier than the earliest sink latency of all trees unless it was there. Downsizing moves the early subtrees toward the latest latency, so it gives back skew and area; it also lightens the net, so the other children of the net get earlier, and the floor keeps that from widening the skew from below.

A pass the model sees no gain in is not committed. Every pass is one transaction in which the cells it added, moved or grew go on free sites (a free site where one is near, else legalised with the cells around them, as `cts.build` places its buffers, see [tree building](/design/cts/tree-building/)), and is followed by up to three passes of sizing for area, each kept when the timer finds it lowers the tracking error, or keeps it and lowers the area, within the slew limit; one that does not is undone and tried again with half the share. The pass of sizing for area alone is judged the same way: undone and tried again with half the share when the timer does not keep it. The timer then decides on the group: it is kept when it lowers the tracking error (the worst, then the 95th percentile) with the slews within the limit. The tracking error of a sink is its latency less the median latency of the sinks of its clock root at the same edge: the schedule today is one latency per clock, and the tree has to meet it. The skew bound (`cts.refine.max_skew_ps`) is only the floor of the moves of sizing for latency and relocation. Refinement stops after `cts.refine.iterations` rounds, a round that keeps nothing, or a round after which the best tracking error is no lower, and returns the best state it reached; the passes after it are undone. With `cts.refine.remove_detours` the planned detours of the record are cleared when the skew is within the bound: the timer does not count them, so the skew it gives holds without them.

**Determinism and cost.** The nets of a level are decided in parallel (`sc_kernel::try_map`) and the moves come out in node order; the result is the same at any thread count. The work of a net is its children times the cells or places times the stages of the net; the memory per task is the stages of one net. The serial parts are the commit of a pass and the timer update, both one per pass.

**The timer's part.** A resize or a move of a clock buffer makes the timer's values stale and its clock times out of date; the read of a pass runs the clock pre-pass alone (`Timer::clock_pin_times_alone`, the first step of a full update, which reads only the clock network), once per read for all trees, and the data arrivals stay stale, since refinement reads none of them. A repeater is a topology edit of the clock network and builds the timer again (`IncrStats::rebuilds_clock_network`). Measured on `opope.default` (the corpus flow at density 1.0 with the tree of `cts.build`, 16 threads, load average 26 to 67), the same passes and result either way: with a full update per read the command takes 952 s of CPU, 812 s of it in the 20 reads; with the pre-pass alone it takes 249 s, 50 s of it in the reads, 175 s in the model of the passes over 28 proposals and 11 s in the commits (4 s of them building the placement model).

**Decision: published tuning order, the timer decides, the best state is kept.** Evidence: the order is that of the ISPD 2010 winner and its low-power follow-up [@contango10; @lkm10]; the model times every stage per edge as the timer does, from the places of the pins the design gives (the origin of each cell, its orientation and the pin shapes of its master), and the figures a pass reports as predicted are the model's times of the legal tree (`predict_legal`: the places the legaliser gave, read before the timer reads the clock). Measured with `bench cts-attr` (a command that is gone; last present at commit `0981630cd9`) (no repair, 8 threads), predicted against measured skew per pass agree to 0.1 ps on all three designs: `ibex.minimal` (1,967 register clock pins) 153.7 against 153.7 ps for sizing for latency, 141.4 against 141.4 for sizing for area and 174.1 against 174.1 for relocation; `ibex.full` of the older netlist (63,440 pins, 1,262 clock gates) 348.5 against 348.5, 293.1 against 293.1 and 299.1 against 299.1; `ibex.full` of the current netlist (238 gates) 253.2 against 253.2, 253.2 against 253.2 and 279.3 against 279.3. Three terms made the gap before. The model took the larger of the two edges for every stage (22 ps on sizing for latency); the legaliser moved the cells (a mean of 7 ps and up to 143 ps at a sink of the older netlist, 0 for a sink with no displaced cell on any net of its path); and the model took every buffer as placed in orientation N. The last is small in distance (up to 0.7 um for an input pin, 0.02 um for an output pin) and large in delay: a net of more than 11 pins is a Prim-Dijkstra tree, whose shape changes with the places of its pins, so a stage of 17 to 21 loads and an input rise slew of 250 to 350 ps was off by up to 17 ps (the delay of the whole stage 300 to 400 ps). The clock-tree column of `bench timing-correlate --stages --clock-tree` reads the stage as the timer describes it and so cannot see this; it also times the stage on the places of the design (`stage.*.design`: 0.000 ps on all three designs) and with every cell in orientation N (`stage.*.north`: worst 16.7 ps delay and 23 ps slew on the current netlist, 18.1 and 25.2 on the older one). The timer decides each pass. Revisit when: another order or acceptance measures better on the pinned designs.

**Decision: a pass is kept when it lowers the worst tracking error, then its 95th percentile, then the skew across the trees.** A tree is judged by how well each sink tracks the latency its schedule gives it (today one latency per clock), so the acceptance is the tracking error of each sink against the median of its tree at its edge, the worst first, then the 95th percentile, then the skew over the sinks of all trees (a sink below a clock gate measured through the gate); the area decides only among passes with equal figures, and refinement stops at the first round that no longer lowers them. Judged by the skew first, a pass was refused for 1 ps of skew that lowered the worst tracking error by 18 ps (ibex.minimal, speed pass: skew 93.4 to 94.4 ps, worst tracking 85.0 to 66.9 ps), and the skew of all sinks says little about a sink that tracks its own tree: on ibex.full with 238 clock gates (B of the one path on the tree building page) a pass that narrows the skew can move the extremes of one tree apart. The price is skew: on ibex.full with 1,262 gates the last kept pass (sizing for area, 7,171 moves) takes the worst tracking error from 143.0 to 137.5 ps and the skew from 214.1 to 221.7 ps. A schedule with planned skew per sink, or a figure per pair of launching and capturing sinks, would change it. `cts.refine.max_skew_ps` (default: the skew at the start) only sets the floor of the moves of sizing for latency and relocation. Measured: the corpus flow at density 1.0 through `legalize_new`, then `cts.build` and `cts.refine` with repeaters (`cts.refine.repeater_step_um` 20) and no round margin (`cts.refine.min_round_gain` 0) at 16 threads (load average 14 to 235 from other work on the host); the error and latency by our timer on propagated clocks with Steiner wires; CPU of the whole command.

| Design | Tracking error worst / p95 (ps), before and after | Latency, largest (ps) | Area (um^2) | Rounds | Wall / CPU (s) |
|---|---|---|---|---|---|
| `opope.default` | 440 / 333 to 316 / 200 | 5463 to 5232 | 98 434 to 66 321 | 2 | 27 / 179 |
| `ibex.full` | 519 / 250 to 274 / 149 | 4774 to 4141 | 70 217 to 50 562 | 3 | 108 / 272 |
| `cvfpu.full` | 229 / 176 to 141 / 74 | 3422 to 3185 | 19 925 to 13 721 | 2 | 30 / 46 |

What each pass buys: the passes that were kept are sizing for latency with its sizing for area (`ibex.full` 519 / 250 to 334 / 182 in round 1, 26 s plus 3 s of CPU; `cvfpu.full` 229 / 176 to 141 / 74, 5 s plus 1 s), relocation (`ibex.full` 334 / 182 to 321 / 156, then 274 / 149 in round 2; `opope` 440 / 333 to 316 / 200 with its sizing for area, 16 s plus 9 s) and sizing for area (`ibex.full` 290 / 156, 5 s). Repeaters were tried in every round and never kept (12 s to 17 s of CPU each on `opope` and `ibex.full`, plus their sizing for area), and the last round of each run kept nothing (`opope` 82 s, `cvfpu.full` 18 s, `ibex.full` 89 s of CPU in the round that ended it). With the acceptance by latency under a skew bound on the same `opope` tree only relocation was kept (440 / 294 at 5227 ps).

**Decision: sizing for area keeps the earliest sink and is tried again with half the slack.** A smaller cell lightens the net it is on, so the other children of the net get earlier; with the target the latest latency and no floor, sizing for area moved the earliest sinks down and the skew across the trees up, and the pass that runs alone was judged once, at the whole slack. On ibex.full with 1,262 clock gates (A of the one path on the tree building page) no pass was kept: sizing for latency and relocation raised the skew (291 to 344 and 360 ps), and sizing for area alone took the area from 328,830 to 232,231 um^2 but the skew from 291 to 308 ps (the latest sink 9 ps later, the earliest 8 ps earlier), so the build's area stayed. Sizing for area now leaves no subtree earlier than the earliest sink of all trees unless it was there, as sizing for latency keeps its floor, and the pass alone is undone and tried again with half the slack when the timer refuses it, as after the other passes; on A the try at a quarter of the slack is kept. Measured with the inputs of the one path (A, B: ibex.full with 238 gates, C: ibex.minimal; `cts.build`, `cts.refine`, then the setup and hold repair with `legalize_changed`, 8 threads, load average 7 to 14 from other work), before / after, skew and worst / 95th percentile tracking error in ps, area in um^2: A 291, 185 / 85, 328,830 to 279, 153 / 85, 236,382 (latency largest 3,616 to 3,603 ps, setup closes at +1 ps, hold +89 ps); B 294, 166 / 92, 63,256 both (the same passes are kept); C 114, 64 / 56, 5,574 to 113, 67 / 60, 5,291. A model of a net that gives the latest sink within a picosecond of the timer would let sizing for area take the whole slack in one pass.

**Decision: after the rounds, sizing for area goes on while the tracking error stays below a target.** The rounds lower the error first, so a tree that starts with a small error keeps its area: every pass of sizing for area raises the error a little and is refused. `cts.refine.track_target_pct` (5 percent of the latest latency at the start; 0 for none) says which error is good enough. From the state the rounds return, up to six passes of sizing for area run, each kept when it lowers the area while the worst error and its 95th percentile stay below the target (or do not rise) and the skew stays within `cts.refine.max_skew_ps` (or does not rise), with half the share of the slack after a refusal. The target applies after the rounds only: with the target inside them, a round that saved area below the target took the place of one that lowered the error, and the clock buffers of cv32e40p.default got larger (7,965 to 9,884 um^2 at 3 percent and more).

Measured with `bench corpus pnr --kit sky130 --to cts` at 8 threads on top of `aa5a0d1238`, without a target and with 5 percent; the slacks are those at the end of the timing repair after the tree, on propagated clocks:

| Design | Period (ps) | Clock buffer area (um^2) | Worst tracking error (ps) | Setup slack (ps) | Hold slack (ps) |
|---|---:|---:|---:|---:|---:|
| cv32e40p.default | 14,000 | 7,965 to 7,596 (-4.6 %) | 33.5 to 39.8 | 982.6 to 978.9 | 165.2 to 158.8 |
| cv32e40p.default | 13,300 | 10,365 to 8,847 (-14.6 %) | 50.4 to 52.6 | 252.7 to 250.8 | 171.9 to 179.1 |
| cv32e40p.default | 12,600 | 10,712 to 8,670 (-19.1 %) | 41.0 to 43.6 | 238.5 to 211.1 | 173.4 to 157.8 |
| cv32e40p.default | 11,900 | 10,456 to 9,136 (-12.6 %) | 38.8 to 39.9 | 63.5 to 83.4 | 176.4 to 177.4 |
| ibex.minimal | 13,000 | 9,699 to 6,939 (-28.5 %) | 73.7 to 81.7 | 98.9 to 126.1 | 169.9 to 174.9 |
| ibex.minimal | 12,350 | 6,909 to 6,603 (-4.4 %) | 47.2 to 50.5 | 7.1 to 8.3 | 164.6 to 160.4 |
| ibex.minimal | 11,700 | 6,528 to 6,430 (-1.5 %) | 59.8 to 63.3 | 1.9 | 167.9 to 153.0 |
| ibex.minimal | 11,050 | 6,220 to 6,196 (-0.4 %) | 71.7 to 72.8 | 2.9 | 171.1 to 172.2 |
| serial_link.default | 4,800 | 7,456 | 66.8 | 93.4 | 115.3 |
| serial_link.default | 4,560 | 10,797 to 8,441 (-21.8 %) | 70.1 to 59.1 | 117.0 | 15.7 to 93.6 |
| serial_link.default | 4,320 | 6,361 to 6,294 (-1.1 %) | 94.8 | 11.6 | 143.8 |
| serial_link.default | 4,080 | 7,704 to 6,985 (-9.3 %) | 72.2 to 72.0 | 4.0 | 140.7 to 114.1 |
| ibex.full | 20,000 | 231,002 | 161.4 | 0.0 | 246.1 |
| cva6.default | 31,000 | 72,708 | 126.9 | 23.2 | 255.5 |

The area falls or stays the same in all 14 pairs and every run meets setup and hold. The slack left is not always larger: on cv32e40p.default setup loses 3.6, 1.9 and 27.4 ps at three periods and gains 19.8 ps at the shortest one, and hold loses up to 27 ps (serial_link.default at 4,080 ps). The smallest period each design meets was not searched. At the periods of the corpus, 2 and 3 percent save the same as 5 on cv32e40p.default and nothing on ibex.minimal. Three pairs keep no pass. On ibex.full the error after the rounds (161.4 ps) is above the target (155.1 ps) and each pass raises it; on serial_link.default at 4,800 ps it is 0.6 ps below the target; on cva6.default the error stays below the target (175.8 ps), but the skew after the rounds (227.8 ps) is above its bound (204.2 ps) and each pass raises it.

Revisit when: a design misses its period with the target and meets it without, or a schedule gives each sink its own target.

**Decision: no repeater pass by default, and a round must take off a tenth of the worst error to start another.** Measured on the same three trees, one run each (16 threads, load average 14 to 146 from other work, which moves the CPU figures by about a fifth): every variant below ends at the same tracking error, latency and area as the table above.

| `cts.refine` knobs | `opope.default` CPU (s) | `ibex.full` CPU (s) | `cvfpu.full` CPU (s) |
|---|---:|---:|---:|
| `repeater_step_um` 20, `min_round_gain` 0 | 214 | 295 | 46 |
| `repeater_step_um` 0, `min_round_gain` 0 | 126 | 191 | 34 |
| `repeater_step_um` 0, `min_round_gain` 0.05 | 153 | 208 | 24 |
| `repeater_step_um` 0, `min_round_gain` 0.1 (the defaults) | 150 | 136 | 24 |

The repeater pass was never kept on these designs nor on the corpus Ibex above, so it is off (`cts.refine.repeater_step_um` 0) and stays available. The margin changes only `ibex.full` here: its second round takes 5.5 % off the worst error (290 to 274 ps), so with 0.1 the third round, which kept nothing, does not run. On `opope` and `cvfpu.full` the first round takes 28 % and 38 % off and the second keeps nothing, so no margin saves it.

Revisit when: a schedule with unequal targets reaches refinement (the error is then against each sink's target), a design keeps the repeater pass, or a round after a small gain keeps a large one.

**Measured: the corpus Ibex against the reference tree.** Input as on [Tree building](/design/cts/tree-building/): `ibex.minimal` (sky130 hd, 2,007 register clock pins behind one clock gate) placed by OpenROAD-flow-scripts with repair, `clkbuf_4`, `clkbuf_8` and `clkbuf_16`, `cts.max_slew_ps` 400, measured at commit `36ff866708` with a comparison command that has since been removed, at 8 threads (load average 27 to 22). Ours: `cts.build` then `cts.refine` with its defaults (the skew bound is the skew of the build, 108.5 ps under our timer); the reference: `clock_tree_synthesis -sink_clustering_enable -repair_clock_nets` and `detailed_placement`. The external timer is OpenSTA inside OpenROAD on its own placement parasitics; our timer runs with propagated clocks on its Steiner wire model.

| Figure | Built | Built and refined | Reference |
|---|---|---|---|
| Latency, rising edge, external timer (ns) | 1.529 to 1.617, median 1.581 | 1.362 to 1.504, median 1.433 | 1.301 to 1.438, median 1.392 |
| Global skew, rising / falling edge, external timer (ps) | 88 / 242 | 142 / 330 | 138 / 318 |
| Latency, rising edge, our timer (ns) | 1.618 to 1.727, median 1.677 | 1.436 to 1.541, median 1.513 | 1.299 to 1.442, median 1.396 |
| Global skew, rising / falling edge, our timer (ps) | 109 / 199 | 105 / 298 | 143 / 321 |
| Largest slew at a register clock pin, external / ours (ps) | 96 / 108 | 99 / 111 | 75 / 84 |
| Clock buffers and their area (um^2) | 353, 4,108 | 353, 3,533 | 441, 8,291 |
| Clock wire, Steiner trees over each net (mm) | 28.2 | 27.7 | 28.1 |
| Legal by both checkers | yes | yes | yes |
| Run time of the tree, wall / CPU (s) | 0.20 / 0.22 | 6.74 / 22.1 | 2.06 / 2.96 |
| Peak memory of the run (MiB) | 128 (reading alone 123) | 180 (119) | 354 (157) |

Refinement takes 78 % of the latency gap to the reference (median 189 ps above it, then 41 ps) with 43 % of its buffer area. The gap left is a level: the tree below the clock gate has five buffer levels where the reference has four, and refinement keeps the number of levels. The external timer gives our trees 20 to 55 ps more skew and 80 ps less latency than our timer does, while the two agree within 4 ps on the reference tree; the bound holds under our timer, and the external skew moves by 15 ps between runs that our timer gives the same skew: with `cts.refine.max_skew_ps` 120 the same input gave 103 ps under our timer and 127 ps under the external one (median 1.435 ns, 3,307 um^2). In the runs on our timer, a pass of sizing for latency gained 90 to 120 ps, relocation 45 to 70 ps in its first round and under 15 ps after, and repeaters were never kept: no clock net of this tree is slow enough for a stage of its own to pay. Wire slews dominate the internal slews of 200 ps: the nets of the upper levels carry 150 fF of wire on 700 um. The model of a net takes the unit RC of the clock nets (`wire.clock_*`, here met3), as the timer does for nets driven from the clock network; with the signal unit RC (met1) and a bound of 120 ps the run reached 1.437 ns of median latency, 143 ps of external skew and 2,998 um^2.

**Measured: threads.** The same input with `--ours-only` at 1 and 8 threads, back to back (load average 46 at the start, 92 for the run at 8 threads): the same tree at both (353 buffers, 3,533 um^2, the same latencies to the picosecond). Build and refine took 22.6 s wall, 21.9 s CPU, 177 MiB peak at 1 thread, and 15.4 s wall, 27.0 s CPU, 275 MiB at 8; the build alone 0.41 and 0.20 s, 130 and 128 MiB. The full updates of the timer's values take most of the time; at 8 threads they hold more of the timer's work arrays at once.

## Useful skew

**Schedule, then build.** `cts.schedule` belongs to the timer stage C0 and needs only constraints and a placement. It times with ideal clocks, computes a target offset per sink and writes the targets as `Offset` annotations into the timer's latency annotation table (see C0-D5 on [Timer requirements](/design/cts/timer-requirements/)), where pre-CTS timing and optimisation see them as pin latencies on top of the zero-offset latency. `cts.build` reads them as sink offsets and builds to them; the builders merge with offsets, which is the UST/DME form [@tsao02]. `cts.refine` then tunes to the targets instead of to zero skew [@ewetz17]. There is no separate useful-skew tuner. This is the order of Held et al. [@held03].

**The scheduler trait.** `sc-app` builds the input as plain data, so `sc-cts` does not depend on `sc-timing` (D2). `SkewScheduler` takes:

- the register graph (`RegisterGraph`) with, per timed pair (launch sink, capture sink), the setup and hold slack at the current latencies, not path delays. Multicycles, half-cycle relations, uncertainty and exceptions are already in those slacks, because the timer's checks computed them; offsets add $o_{capture} - o_{launch}$ to a setup slack and subtract it from a hold slack, and that is all the scheduler adds. The edge list is appendable, so an incremental solver can take added pairs without a new graph;
- per sink an earliest and a latest latency bound, which need not be symmetric (default plus and minus `cts.skew.max_offset`);
- fixed nodes with offset 0;
- a list of piecewise-linear cost terms with weights: timing, skew sum, buffer count, power.

It returns a target offset per sink. All delays are per-scenario vectors. The determinism contract is stated on the trait: the same targets at any thread count.

**What `cts.schedule` feeds the trait.**

- Pairs come from the register-pair query (T15): per endpoint below `cts.skew.pair_slack` the K worst paths with distinct start registers, for setup and for hold.
- The slacks are taken with the current `Offset` removed (setup $s(0) = s - (o_{capture} - o_{launch})$, hold $s(0) = s + (o_{capture} - o_{launch})$), so a second run replaces the schedule and does not stack on it.
- Nodes are the clock sinks and the enables of clock gates (C0-D8). I/O ports (their delays refer to the ideal clock at the port), latches, macro clock pins and sinks outside `cts.schedule.clocks` are fixed nodes, merged into one reference node. The bounds $lo_i \le o_i \le hi_i$ are edges to the reference node.
- A pair that ends at or passes a borrowing latch takes its slack from the timer's borrowing rounds at each new query, not as a fixed pair constraint.

**Formulation.** Maximise lambda subject to, for a setup pair (i, j), $o_i - o_j \le s_{setup}(i, j) - \lambda$, for a hold pair `o_j - o_i <= s_hold(i, j) - cts.skew.hold_margin`, and the bounds. Only setup edges carry lambda, so the optimum is a minimum cost-to-time ratio cycle (cost the slack, time 1 on setup edges and 0 on hold and bound edges) [@albrecht99; @held03; @deokar94]. `mean_cycle` solves it by Howard's policy iteration, the fastest of the optimum cycle ratio algorithms in a published comparison [@dasdan04], and then repeats on the rest of the graph to balance the remaining slack [@albrecht99]. A cycle of hold and bound edges alone has time 0; after the feasibility check below its cost is not negative, so it does not bound lambda and the policy step takes its ratio as infinite.

**Feasibility first.** A negative-cycle check (Bellman-Ford) on the hold and bound edges alone, without lambda, runs before the ratio. A negative cycle means no offsets meet the hold margin. The response, in order: relax the margin on the edges of that cycle down to 0; if the cycle stays negative (hold violations at zero skew), fix its nodes at offset 0, report the cycle as a coded diagnostic and leave it to hold repair. The scheduler never fails silently.

**End condition.** After a schedule the offsets are applied in the timer (a local update of the annotation table), and every setup and hold slack is checked again by the timer, not only the scheduled pairs. A hold slack below the margin or a setup slack below the scheduled lambda (a pair outside the K lists or above the slack bound) adds those pairs, and the scheduler runs again. After `cts.schedule.iterations` rounds the offsets of the sinks on the remaining violations move toward 0 until the timer's check passes. The reported numbers are those of the final check.

**Output.** `Offset` annotations per sink and clock (equal for rise and fall, early and late), one commit, and a schedule record: scheduler and version, knobs, scenario, worst setup slack before and after, hold floor, offset histogram, pair coverage, relaxed and fixed cycles. `cts.build` copies the record into the tree metadata of the clock tree record. Nodes are visited in `ClockSinkKey` order and ties break by key at every choice.

| Implementation | Method | Role |
|---|---|---|
| `mean_cycle` | Maximise the worst setup slack subject to hold slack at least `cts.skew.hold_margin`, as a minimum cost-to-time ratio cycle problem on the constraint graph [@albrecht99; @held03]; graph form [@deokar94] | Default |
| `lp` | The linear program of the same problem with the cost terms [@fishburn90], solved by `good_lp` with the pure-Rust `microlp`, or by an out-of-process solver as a worker process | Experimental implementation; the test oracle on small designs |
| Sweep | Fast scheduling on a sparse graph [@ewetz15] | Second graph method |
| Robust | Quadratic programming for slack margins [@kourtev99] | Later |

**Decision: graph scheduler by default, LP allowed.** Evidence: graph methods scale to large designs, are deterministic and need no external solver [@albrecht99; @held03]; the LP is the exact formulation [@fishburn90] and keeps other objectives open. The combination of hold and power terms is our engineering on top of [@albrecht99]. Revisit when: the LP scheduler wins on slack at an acceptable run time on the pinned designs.

**Decision: slacks at the current latencies, feasibility before the ratio, the timer's check at the end.** Evidence: slacks carry every constraint the timer applies, so the scheduler needs no model of multicycles, exceptions or latches; removing the current offsets makes a run repeatable; a hold-only negative cycle has no feasible offsets whatever lambda is, so it must be found and handled first; the pair lists are bounded by K and the slack bound, so only a full check proves that no pair outside them was made worse. Revisit when: experiment X1 on [Timer requirements](/design/cts/timer-requirements/) shows the bounded pair lists losing slack, or a scheduler needs path delays rather than slacks.

## Hold repair and concurrent clock and data

Both are `opt.*` steps of optimisation, not `cts.*` commands.

- **Hold repair** runs after `cts.refine`. It inserts delay on data paths with the optimisation buffering and sizing API and the timer's what-if evaluation, and may use CTS moves (delay buffers and buffer sizing on the tree) through the `ctree` hooks. CTS has no data-path buffer inserter of its own.
- **Concurrent clock and data optimisation** alternates data-path optimisation and latency moves on the tree on the same slack, as in [@held03]. The latency moves go through the `ctree` hooks, so the tree stays valid.

**Decision: hold repair is an optimisation step.** Evidence: one buffering implementation serves data paths and clock trees; the hooks keep the tree valid. Revisit when: the optimisation API cannot express a CTS move.

## Clock gates

- **Built trees keep gates where synthesis and placement put them.** Each gate is a root for its fan-out and a sink with an offset for its parent. The enable check of a gate reports the timing cost of its latency.
- **Gate moves.** A gate policy clones a gate whose fan-out is spread, merges gates with the same enable, or moves a gate towards its sinks or its driver to trade enable slack for skew, predicting latency with `cts.estimate`. Published bases: gated clock routing [@ohpedram01] and activity-driven clock design [@farrahi01]. Cloning and merging change the netlist structure, so the equivalence gate must prove them.
- **Synthesis** gets a pre-CTS gate latency from `cts.annotate` through the latency annotation table.
