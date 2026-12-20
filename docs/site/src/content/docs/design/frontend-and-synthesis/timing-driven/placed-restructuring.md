---
title: Restructuring on the placed netlist
description: The phase restructure of optimize, which covers the critical logic of a placed netlist again, repairs the result and keeps it when the placed timer is better.
---

The moves of the placed setup repair keep the function of every cell: a size, a pin swap, a buffer, a copy of a gate (see [Optimisation engine](/design/frontend-and-synthesis/timing-driven/engine/)). When the repair ends with a wall of endpoints near the worst slack and no move left on them, the logic itself has to change: a complex gate split so that the late input is nearest the output, a buffer or an inverter taken into the cell beside it, a full adder cell split into a sum cell and a carry cell. The phase `restructure` of `optimize` (the pass `restructure_timing`) makes these changes on the placement, with the engine of the critical remap of synthesis and the placed timer as the judge.

## Decision

**Off by default.** `opt.restructure.enabled` is off: the phase gains at some missed targets and not at others, and a round costs a whole setup repair (see Evidence). With the knob off, the result of `optimize` is the one without the phase.

**Where it runs.** After the phases `design_rules` and `setup`, in the preset of the stage `placed` when `opt.restructure.enabled` is on, or when `phases` names it. It does nothing on a design that meets its timing (`OPT0161`).

**A round is a block.** One round is:

```mermaid
flowchart TD
  seeds["Seeds: gates within the band of the worst slack"] --> regions["Regions: grown by fan-in levels, cut by cost"]
  regions --> cover["Cover each region for delay, then area"]
  cover --> splice["Splice all covers, place the new cells"]
  splice --> drv["repair_design"]
  drv --> setup["repair_setup"]
  setup --> judge{"Placed timer better, no new rule violation?"}
  judge -->|yes| keep["Keep, next round"]
  judge -->|no| back["Take the whole block back, stop"]
```

1. The seeds are the gates whose slack on the placed timer is below zero and within `opt.restructure.band_pct` percent of the shortest clock period of the worst setup slack: the epsilon-critical network [@singh88], read on the placement.
2. The regions grow from the seeds by `map.scope_halo` levels of fan-in gates and are cut by `opt.restructure.region_cost`. The round driver, the region import, the covers in parallel waves, the region check and the splice are those of the critical remap of synthesis (see [Mapping with timing](/design/frontend-and-synthesis/timing-driven/mapping-with-timing/)); the timer behind them is the placed one: arrivals at the pins of a region, required times less the wire delay to the sinks, loads with the wire of the net.
3. Each region is covered by arrival and then for area under the required times [@mishchenko07]. A region whose cover misses a required time is also covered in its arrival-driven form, in which the AND trees are built again with the latest input nearest the output, and the cover with the higher worst output slack is taken. An output of a region whose slack is above the band is asked for the slack of the band only, so the cover spends area only on the outputs in the band.
4. All covers are spliced in one commit. The new driver of an output net of a region is placed where the old driver was; every other new cell at the centroid of the cells it is connected to. A cell whose place would reach past the die is moved inside it. Buffers and inverters are gates of a region, so a cover decides again whether a net needs them.
5. The passes `repair_design` and `repair_setup` run on the result with their own knobs.
6. The placed timer judges the block against the figures before the round, by the rule of the setup repair: the worst slack rises, or the total negative slack rises while the worst slack stays in the band of `opt.repair_timing.wns_band_pct`. Neither the nets the covers touched nor the design as a whole may break more design rules than before; the second count is for the sinks that a buffer of the repair moves to a new net. A block that passes is kept (`OPT0168`) and the next round starts, up to `opt.restructure.rounds`. A block that fails is taken back whole, covers and repair, and the rounds end (`OPT0160`, `OPT0167`); the notes and metrics of its two repairs are dropped with it, because they describe a netlist that no longer exists.

**Why the judge comes after the repair.** A cover gives the smallest cell of each function. A netlist the setup repair has worked is sized cell by cell. So right after its splice a cover is slower than what it replaced, also where its structure is the better one, and a judge at that point refuses nearly every region. The structure can only be judged once it is sized, and the sizing that counts is the one the flow has: the setup repair.

**Why the new cells are not sized before the repair.** Sizing every new cell to a gain before the repair makes the cells off the critical paths as large as the ones on them. The repair does not give that area back. Left at the size of the cover, a cell that breaks a limit is sized or buffered by the design-rule repair, and a cell on a critical path by the setup repair.

**The cover model.** The delay of a cell is that of its family at the gain `timing.gain_target` [@sutherland99], without the fanout term: the repair that follows sizes each cell to its load. The load of an output of a region is the load of the placed timer, wire included; a net inside a cover is its pins, because its cells have no place yet. The model decides the cover only; the judge reads the placed timer.

**What a region never holds.** A gate `set_dont_touch` marks or with a pin on a marked net, a gate on a constant net, a gate of the clock network, a cell the hold repair inserted, a cell with a fixed place, a sequential cell, a cell the RTL instantiates. A region with logic that no usable cell covers stays as it is (`SYN0437`): the netlist is legal with a half adder cell whose sum has no XOR cell in the library, and the pass does not fail on it.

**Check.** With `run.self_check` each spliced region is compared with the region before it by simulation; the edits of the two repairs have their own checks.

**Parallel and serial.** The slack reads, the covers and the region checks of a round run in parallel, one slot per region, in region order. The plan, the timer reads of a region, the splices and the placement of the new cells are serial and as long as the edit. The repair of a round has the parallel structure of the setup repair and is the cost of the phase. The result is the same at any thread count.

**Memory.** A wave of covers holds the scratch logic of its regions, so the covers need the wave size times the largest region (`opt.restructure.region_cost`). The repair of a round has the bound of the setup repair. The journal is the part that grows: the pass opens one mark for all its rounds, so that a failed pass takes every round back, and an open mark keeps each edit made after it together with what the timer and the other analyses need to go back over it. The journal is therefore bounded by `opt.restructure.rounds` times the edits of one round, covers and repairs, and is given back when the pass ends.

## Evidence

The rules are pass cases under `crates/sc-opt/tests/passes/restructure_timing/`, each with the fault that makes it fail: a critical cone covered again and placed, a late leaf of an AND chain moved to the last gate, a buffer read as a gate of its region, a cone cut at the region bound, a cover that is slower until the repair sizes it and is kept, a round taken back because it is not better and one taken back for a design rule, an output above the band covered for area, a region left as it is because no usable cell covers it, a new cell kept inside the die, and a met design left alone. `tests/it/restructure_threads.rs` compares a kept round at one and eight threads.

**Measured, the phase off against on.** `cargo xtask bench corpus pnr --kit K --variant V --period-ps P --stop-after legalize_new --timing-steps timing_gp,timing_legal --threads 16`, from RTL, on seven points of `ibex.minimal` and `cv32e40p.default` on ASAP7 and sky130. Each point runs five times, at the period and the period plus and minus 1 ps and 2 ps, inputs that should not change the result. The two arms are one binary: the arm off runs the step `timing_gp` with the phase `setup`, the arm on with `setup` and `restructure` (set in the harness for the measurement). The achieved period is the period less the worst slack after `timing_legal`, so it includes what legalisation does to the new cells. The figures are the median and the range of the five runs; CPU and peak memory are those of the step `timing_gp` and of the run.

| design and kit, target ps | phase | achieved period ps | cell area um2 | step CPU s | peak memory GiB | rounds kept in each run |
|---|---|---|---|---|---|---|
| ibex.minimal ASAP7, 1600 | off | 1600.0 (1598.0 to 1602.0) | 1866.9 (1844.0 to 1871.2) | 16 (13 to 27) | 0.6 (0.6 to 0.6) | |
| ibex.minimal ASAP7, 1600 | on | 1600.0 (1598.0 to 1602.0) | 1866.9 (1844.0 to 1871.2) | 15 (14 to 22) | 0.6 (0.6 to 0.6) | met |
| ibex.minimal ASAP7, 1000 | off | 1369.8 (1357.5 to 1371.1) | 1950.1 (1945.6 to 1952.3) | 174 (159 to 201) | 1.7 (1.5 to 1.7) | |
| ibex.minimal ASAP7, 1000 | on | 1369.8 (1357.5 to 1371.1) | 1950.1 (1945.6 to 1952.3) | 289 (266 to 292) | 2.1 (2.0 to 2.2) | 0, 0, 0, 0, 0 |
| ibex.minimal ASAP7, 700 | off | 1421.9 (1412.8 to 1429.6) | 1888.3 (1882.5 to 1890.2) | 142 (128 to 158) | 1.4 (1.3 to 1.5) | |
| ibex.minimal ASAP7, 700 | on | 1377.0 (1369.5 to 1393.6) | 1967.6 (1961.0 to 2002.6) | 354 (314 to 402) | 3.1 (2.9 to 3.9) | 2, 3, 2, 2, 4 |
| cv32e40p.default ASAP7, 1000 | off | 1285.5 (1280.7 to 1291.8) | 2629.3 (2626.8 to 2629.8) | 49 (46 to 58) | 1.2 (1.1 to 1.3) | |
| cv32e40p.default ASAP7, 1000 | on | 1281.5 (1273.3 to 1288.5) | 2659.9 (2629.5 to 2727.6) | 119 (80 to 176) | 2.0 (1.6 to 2.7) | 0, 0, 1, 3, 1 |
| ibex.minimal sky130, 13000 | off | 13000.0 (12998.0 to 13002.0) | 106624.8 (106611.0 to 106663.6) | 1 (1 to 1) | 0.5 (0.5 to 0.5) | |
| ibex.minimal sky130, 13000 | on | 13000.0 (12998.0 to 13002.0) | 106624.8 (106611.0 to 106663.6) | 1 (1 to 1) | 0.5 (0.5 to 0.5) | met |
| ibex.minimal sky130, 8000 | off | 8145.5 (8143.2 to 8220.8) | 126876.7 (124030.2 to 127265.8) | 222 (77 to 337) | 2.7 (1.7 to 3.2) | |
| ibex.minimal sky130, 8000 | on | 8128.8 (8072.8 to 8220.8) | 128874.9 (124030.2 to 130696.6) | 651 (489 to 1067) | 5.5 (3.3 to 6.8) | 2, 2, 0, 1, 1 |
| cv32e40p.default sky130, 14000 | off | 14000.0 (13998.0 to 14002.0) | 148775.2 (148755.2 to 148794.0) | 2 (2 to 2) | 0.5 (0.5 to 0.5) | |
| cv32e40p.default sky130, 14000 | on | 14000.0 (13998.0 to 14002.0) | 148775.2 (148755.2 to 148794.0) | 2 (2 to 2) | 0.5 (0.5 to 0.5) | met |

The rounds are listed in the order of the periods: the target, plus 1 ps, minus 1 ps, plus 2 ps, minus 2 ps.

- **Met points.** At the three points that meet their target the phase stops at its first read and the netlist is the same Verilog in all fifteen pairs.
- **ibex.minimal ASAP7 at 700 ps.** On is faster than off in all five pairs, by 24.4 to 52.9 ps, for 3.8 to 6.0 % more cell area. The range of the arm off is 17 ps, so the gain is outside it.
- **ibex.minimal ASAP7 at 1000 ps.** The first round is taken back in all five runs, so the netlist is that of the arm off; the phase costs its one round.
- **cv32e40p.default ASAP7 at 1000 ps.** The pairs differ by 0, 0, +0.8, -11.2 and -10.3 ps (on less off) for 0 to 3.7 % more area. The range of the arm off is 11 ps: the gain is inside it, and one pair is worse.
- **ibex.minimal sky130 at 8000 ps.** After `timing_gp` three of the five runs with the phase meet the target and none without it does. After legalisation the pairs differ by -72.6, -71.5, 0, -51.4 and +30.0 ps for 0 to 3.4 % more area: legalisation and detailed placement take back 70 to 175 ps, and one pair ends worse. The range of the arm off is 78 ps.
- **Cost.** At the missed points the step takes 1.4 to 8.5 times the CPU time of the arm off in a pair (the medians of a point: 1.7 to 2.9 times) and the run 1.2 to 2.7 times the peak memory. The CPU time is the design-rule and setup repair of each round; the memory is the journal of the rounds (see Memory).

**Measured, the knob off.** At each of the seven points, at its target, a build with the pass and the knob off gives the Verilog after `legalize_new`, the area, the cell count and the slacks of a build without the pass.

**Measured, threads.** ibex.minimal on ASAP7 at 1000 ps, the arm on, one host, back to back at 16, 1 and 16 threads (load average at the start 20.5, 16.4 and 10.1): the Verilog after `legalize_new` is the same in the three runs. The step `timing_gp` takes 48.0, 125.6 and 46.4 s of wall time and 283.7, 125.6 and 273.7 s of CPU time, and the run 1966, 1933 and 1971 MiB at its peak. The parallel efficiency at 16 threads is 0.37 (CPU time over wall time times threads): the step is the setup repair, whose search is serial between its parallel reads.

## Revisit when

The phase is turned on by default when, on the measurement above, all of these hold:

- the median achieved period with the phase is better than without it at every missed point, and no pair is worse by more than the range of the five runs without the phase;
- the cell area stays within about 3 % of the arm off;
- the cost of a round is bounded: the repair of a round works only the cones of the new cells, or the pass starts from the stall step of the setup repair and not after a whole repair.

What the measurement shows against it:

- **The cover model.** It prices every cell family at one gain. A complex gate whose largest drive cannot reach that gain at its real load is priced too fast, so a cover takes complex gates on the worst paths where simpler cells sized by the repair would be faster. A model that prices a family at the drive it can reach at its load changes this (the extension point `sc_synth::MatchDelay` below). The fanout term of the gain line does not: it prices a load as buffer stages and leaves the choice of the family as it is.
- **The cost of a round.** Each round runs the design-rule repair and the setup repair on the whole design, also when the covers changed a few cones.
- **The journal.** The mark of the pass keeps the edits of every round (see Memory). A pass that needs no mark over all its rounds, or a journal that drops what a kept round no longer needs, removes the growth.
- **Legalisation.** The new cells are placed at centroids, not on sites. Where legalisation moves them far, the gain after `timing_gp` is lost at the end, as on sky130 above.

## Extension points

| Point | Interface | Other published strategies it leaves open |
|---|---|---|
| The timer of a round | `sc_timing::RegionTimer` | A routed timer, a timer with a clock tree |
| The cover model | `sc_synth::MatchDelay` | Liberty tables at the load, a model that prices a family at the drive it can reach |
| The form of a region before its cover | `sc_synth::Decompose` | Sum-of-products balancing [@mishchenko11], structural choices |
| The repair of a round | the passes on `sc-pass` | An area recovery after a kept round |
