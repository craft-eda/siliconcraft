---
title: Restructuring on the placed netlist
description: The phase restructure of optimize, which covers the critical logic of a placed netlist again, repairs the result and keeps it when the placed timer is better.
---

The moves of the placed setup repair keep the function of every cell: a size, a pin swap, a buffer, a copy of a gate (see [Optimisation engine](/design/frontend-and-synthesis/timing-driven/engine/)). When the repair ends with a wall of endpoints near the worst slack and no move left on them, the logic itself has to change: a complex gate split so that the late input is nearest the output, a buffer or an inverter taken into the cell beside it, a full adder cell split into a sum cell and a carry cell. The phase `restructure` of `optimize` (the pass `restructure_timing`) makes these changes on the placement, with the engine of the critical remap of synthesis and the placed timer as the judge.

## Decision

**On by default.** `opt.restructure.enabled` is on. At a missed target the worst slack after legalisation is better with the phase in the median of every measured point and worse in no pair of runs by more than the runs without the phase differ among themselves, and a design that meets its timing is not changed (see Evidence). The known cost is run time, memory and area: at a missed target the step takes 1.2 to 4.0 times the CPU time, the run 1.7 to 2.0 times the peak memory, and the cell area changes by -0.4 to 3.0 % in the medians. That cost is accepted for the gain. With the knob off, the result of `optimize` is the one without the phase.

**Where it runs.** After the phases `design_rules` and `setup`, in the preset of the stage `placed` unless `opt.restructure.enabled` is off, or when `phases` names it. It does nothing on a design that meets its timing (`OPT0161`): it reads the worst slack of the placed timer and returns before it builds the library of usable cells, so such a design is not changed and does not need a library the covers could use. The cells of a kept round are placed off the sites whatever `legalize_changed` says, so a flow runs `place.legalize` with the scope `illegal` after the command.

**A round is a block.** One round is:

```mermaid
flowchart TD
  seeds["Seeds: gates within the band of the worst slack"] --> regions["Regions: grown by fan-in levels, cut by cost"]
  regions --> cover["Cover each region for delay, then area"]
  cover --> splice["Splice all covers, place the new cells"]
  splice --> drv["repair_design"]
  drv --> setup["repair_setup"]
  setup --> again["repair_design again, when the setup repair broke a rule"]
  again --> judge{"Placed timer better, no new rule violation?"}
  judge -->|yes| keep["Keep, next round"]
  judge -->|no| back["Take the whole block back"]
  back -->|"a region took a form, first run of the round"| noforms["Run the round once more with no form"]
  noforms --> regions
  back -->|otherwise| stop["Stop"]
```

1. The seeds are the gates whose slack on the placed timer is below zero and within `opt.restructure.band_pct` percent of the shortest clock period of the worst setup slack: the epsilon-critical network [@singh88], read on the placement.
2. The regions grow from the seeds by `map.scope_halo` levels of fan-in gates and are cut by `opt.restructure.region_cost`. The round driver, the region import, the covers in parallel waves, the region check and the splice are those of the critical remap of synthesis (see [Mapping with timing](/design/frontend-and-synthesis/timing-driven/mapping-with-timing/)); the timer behind them is the placed one: arrivals at the pins of a region, required times less the wire delay to the sinks, loads with the wire of the net.
3. Each region is covered by arrival and then for area under the required times [@mishchenko07]. A region whose cover misses a required time is also covered in its arrival-driven forms (see "The forms of a region" below), and the cover with the highest worst output slack is taken. A region that keeps the cover of the form the netlist has because an arrival-driven form has logic that no usable cell covers is counted in a note of the round (`OPT0169`), also when it makes no edit, and the note stays when the round is taken back. An output of a region whose slack is above the band is asked for the slack of the band only, so the cover spends area only on the outputs in the band.
4. All covers are spliced in one commit. The new driver of an output net of a region is placed where the old driver was; every other new cell at the centroid of the cells it is connected to. A new cell whose neighbours are new cells too takes its place from them once they have one, however long the chain of new cells between it and a placed cell. A cell whose place would reach past the die is moved inside it. Buffers and inverters are gates of a region, so a cover decides again whether a net needs them.
5. The passes `repair_design` and `repair_setup` run on the result with their own knobs. When the timing after them is a gain and the nets the covers touched, or the design as a whole, break more design rules than before the round, `repair_design` runs once more (`OPT0230`).
6. The placed timer judges the block against the figures before the round: the worst slack rises by more than `opt.repair_timing.wns_band_pct` percent of the shortest clock period, or the design meets its timing. A round after which the timer has no worst slack is no gain. Inside that band the setup repair reads two worst slacks as the same, so a smaller rise is no gain; the total negative slack keeps no round, because a round costs area and is run for the period. Neither the nets the covers touched nor the design as a whole may break more design rules than before; the second count is for the sinks that a buffer of the repair moves to a new net. A block that passes is kept (`OPT0168`) and the next round starts, up to `opt.restructure.rounds`. A block that fails is taken back whole, covers and repair, and the rounds end (`OPT0160`, `OPT0167`); the notes and metrics of its repairs are dropped with it, because they describe a netlist that no longer exists.
7. A block that fails and had a region spliced in an arrival-driven form does not end the rounds. The round runs once more from the same state with every region covered in the form the netlist has (`OPT0234`), and that second run is kept or ends the rounds by the rules of step 6.

**Why the judge comes after the repair.** A cover gives the smallest cell of each function. A netlist the setup repair has worked is sized cell by cell. So right after its splice a cover is slower than what it replaced, also where its structure is the better one, and a judge at that point refuses nearly every region. The structure can only be judged once it is sized, and the sizing that counts is the one the flow has: the setup repair.

**Why a round runs again without the forms.** A form is chosen by the times of its cover, and the repair and the placed timer may not confirm them, so a round with a form that is taken back says nothing about the same round without one. In the remap of synthesis the two rounds are compared on the timer of the step before either is judged (see [Mapping with timing](/design/frontend-and-synthesis/timing-driven/mapping-with-timing/)). Here the judge comes after the repair, and a comparison would cost a second repair of the design rules and the setup timing in every round that takes a form. So the round without the forms runs only after the round with them was taken back, for the timing or for the design rules: at most two runs for a round number, one after the other on the one database and the one placed timer, and the second run is not counted against `opt.restructure.rounds`. A round with a form that is kept is never compared with the round without one.

**Why the design-rule repair runs again.** The design-rule repair of a round runs before its setup repair, so it never reads what the setup repair does. A size-up of the setup repair holds the capacitance limit of the net in front of the larger pin, but not the slew at the other loads of that net; a buffer or a removed buffer moves loads between nets. So a round whose timing is better can end with a few nets over a limit that held before, on cells the round did not make. On ibex.minimal sky130 at 8040 ps such a round meets the target and leaves 18 load pins of one net of an inserted buffer 0.25 % over their transition limit, after one of its loads was sized up; the second design-rule repair resizes that one driver and the round is kept with the worst slack unchanged. Loosening the judge would keep the violations; a second repair costs one more run of the pass and one more read of the placed timer, and only in a round that needs it. A round that the second repair does not mend is taken back for the design rules: where no cell meets a limit, the repair takes the cell of least violation, which can give up the size the setup repair chose and the gain with it.

**Why the new cells are not sized before the repair.** Sizing every new cell to a gain before the repair makes the cells off the critical paths as large as the ones on them. The repair does not give that area back. Left at the size of the cover, a cell that breaks a limit is sized or buffered by the design-rule repair, and a cell on a critical path by the setup repair.

**The forms of a region.** A cover chooses cells for the AND and XOR form a region has and never reorders that form, so the form is chosen before the cover. A region whose cover misses a required time has up to three forms, each covered with the same cover and compared by the worst output slack of its cover; of equal covers the form of the netlist stays, then the earlier form of this list:

- the form the netlist has;
- the balanced form: each AND tree built again with the two earliest inputs first, so the latest input is nearest the output. A tree ends at a complemented edge, so a chain that alternates AND and OR, such as a chain of selects, keeps its depth;
- the sum-of-products form (`opt.restructure.sop`, on): SOP balancing [@mishchenko11]. A node has a few cuts of at most six leaves. The function of a cut is written as an irredundant sum of products, of the function or of its complement, whichever is earlier; each product is an AND tree and the sum an OR tree, both with the two earliest inputs first. The arrival of that form follows from the arrivals of the leaves before a gate is made, and a node takes the cut of least arrival. From the outputs back, a node whose required level allows it keeps its two fanins, so the late paths are built again and the rest of the region keeps its gates. When an output cannot meet its required time in any form, the other outputs are asked for no more than the same lateness, because the covers are compared by their worst output slack.

Arrivals and required times are levels: the time past the earliest leaf of the region in gate delays of the cover model (the smallest usable 2-input AND cell at the reference load; `OPT0166` when the model has none). One run of the SOP balancing moves a late input up by the reach of one cut, so it runs again on its result while the lateness of the outputs gets smaller (the most an output is above its required level), at most three times. A late input that passes five selects in series is two gates below the output after two runs.

Against the paper the pass counts one level for each AND gate, takes an XOR as a leaf of every cut, counts area in the gates of a form alone and has its own rule for the required level of a leaf (`crates/sc-logic/src/sop_balance.rs` states each). No form crosses an arithmetic region. The step is serial inside its region and sized by it; the regions of a wave run in parallel.

The forms are candidates and the cover of their cells is the judge, so a form that loses costs its cover only. The sum-of-products form is taken out by `opt.restructure.sop = false`. It is on by default: measured with no form in the remap of synthesis, the form in the phase alone does not move the worst slack by more than the runs differ among themselves, and it costs no measurable run time or memory (see "Measured, the sum-of-products form" under Evidence). Cuts of more than six leaves, a level model with the delays of the cells, or a form from structural choices would change the decision when a measurement shows late inputs that three runs do not reach.

**The cover model.** The delay of a cell is that of its family at the gain `timing.gain_target` [@sutherland99], without the fanout term: the repair that follows sizes each cell to its load. The load of an output of a region is the load of the placed timer, wire included; a net inside a cover is its pins, because its cells have no place yet. The model decides the cover only; the judge reads the placed timer.

**What a gate is.** A gate of a region is known by what it is, never by its name: a combinational library cell whose Liberty function is a truth table of one to six signal inputs for each output, a buffer and an inverter included. So a netlist read from a file, with the instance names of another writer, is restructured like one this session mapped. The synthesis remap takes only the cells named `g<k>`, because the function check of synthesis reads a cell of another name as a cell of the RTL; the placed phase has no such reader. The cells the RTL instantiates are known from the Bit IR of the session, by name. A netlist read from a file has no Bit IR, so a cell that must stay there is marked with `set_dont_touch`. Only a core cell is a gate: a pad or a macro block is not, whatever its function. The combinational cells that are in no region on purpose (marked keep, instantiated by the RTL, a function a region does not read: a three-state output, more than six inputs, a signal inout pin; a signal input that is not connected) are counted once per run by the note `OPT0250`. With a Bit IR, the names of its cells are the only guard of a cell the RTL instantiates: a cell whose instance name differs from the name the Bit IR has for it would be a gate. What would change it: a mark on the instance that says the RTL instantiated it, which would replace the names of the Bit IR.

**What a region never holds.** A gate `set_dont_touch` marks or with a pin on a marked net, a gate on a constant net, a gate of the clock network, a cell the hold repair inserted, a cell with a fixed place, a sequential cell, a tie cell, a cell marked keep, a cell the RTL instantiates, a cell whose function a region does not read. A region with logic that no usable cell covers stays as it is (`SYN0437`): the netlist is legal with a half adder cell whose sum has no XOR cell in the library, and the pass does not fail on it.

**Check.** With `run.self_check` each spliced region is compared with the region before it by simulation; the edits of the repairs have their own checks.

**Parallel and serial.** The slack reads, the covers and the region checks of a round run in parallel, one slot per region, in region order. The plan, the timer reads of a region, the splices and the placement of the new cells are serial and as long as the edit. The repair of a round has the parallel structure of the setup repair and is the cost of the phase. The result is the same at any thread count.

**The band.** `opt.restructure.band_pct` is 0.25. One step `timing_gp` on a kept placed netlist of each missed point, the phase off against on, one run each, gives the gain of the worst slack in ps and the cell area added:

| band, percent of the period | ibex.minimal ASAP7, 700 ps | ibex.minimal ASAP7, 1000 ps | cv32e40p.default ASAP7, 1000 ps | ibex.minimal sky130, 8000 ps |
|---|---|---|---|---|
| 2 | 33.7, 7.1 % | 65.5, 3.3 % | 0, 0 % | met, 2.9 % |
| 1 | 58.7, 3.7 % | 59.7, 4.0 % | 12.7, 1.5 % | met, 4.1 % |
| 0.5 | 86.3, 5.1 % | 64.1, 4.8 % | 4.1, 1.5 % | met, 0.4 % |
| 0.25 | 60.0, 2.2 % | 54.9, 2.6 % | 16.9, 1.6 % | met, 0.3 % |
| 0.1 | 53.8, 2.1 % | 78.8, 1.8 % | 7.4, 0.5 % | met, -0.6 % |

The gain does not grow with the band and the area does. A wide band can also lose the round: at cv32e40p.default the round of the 2 % band replaces 2500 cells, the worst slack falls from -225 to -509 ps after the covers, and the repair brings it back to -249 ps only, so the round is taken back. 0.25 is the widest of the five values that gains at each point for less than 3 % of cell area.

**Memory.** A wave of covers holds the scratch logic of its regions, so the covers need the wave size times the largest region (`opt.restructure.region_cost`). The repair of a round has the bound of the setup repair. The part that grows is the journal of the database: a flow run keeps every commit of the session for undo, whatever marks are open, so the memory of the phase follows its edits, as for every other phase, and is bounded by `opt.restructure.rounds` times the edits of one round, covers and repairs.

**Tried and dropped.** Four ways to lower the cost of a round were measured and are not built:

- **A scope for the repair of a round.** The repair was given only the endpoints below the margin whose slack the covers changed. The covers of a round change 1438 to 1886 endpoints where about 1700 violate: nearly every endpoint reads a covered cone, so the scope removes nothing. The CPU time was the same within 2 %, and one round was lost because the scoped repair has no stall step and so no rebuffer of a stalled endpoint.
- **Closing the mark of a kept round.** It frees nothing: the pass runner holds its own mark over the pass, and the session keeps every commit for undo in any case.
- **A wider band.** The gain does not grow with the band and the area does (the table above).
- **An area recovery on the cells of a round.** The area recovery of the synthesis remap makes a cell smaller when every endpoint behind it stays met or no worse than it is. Its room after a round was measured with a build that lists the cells a round changed with their slack, and it was not built: at a missed target there is next to nothing for it to take. On ibex.minimal ASAP7 at 1000 ps the first round adds 20.3 um2, 1.0 % of the cell area: 13.3 um2 are new buffers of its repairs, 4.7 um2 are cells of the netlist that its setup repair made larger, and the covers are 2.4 um2 larger than the cells they replace. Over the four rounds of that run the cells that are new or larger have 175.7 um2, of which 31.7 um2 are above the smallest cell of their family and 0.1 um2 of that is on a cell whose slack is met; at 700 ps the figures are 74.2, 4.9 and 0 um2, and on cv32e40p.default ASAP7 at 1000 ps 57.2, 3.8 and 0. A cover gives the smallest cell of each function and the setup repair sizes only what its endpoints need, so the area a round adds is in the count of its cells, most of all its buffers, on paths below zero slack. Where a round meets the target (ibex.minimal sky130 at 8000 ps) every cell it changed has slack and 1.6 % of the cell area is above the smallest cell, but there the round lowers the area by 0.4 %.

## Evidence

The rules are pass cases under `crates/sc-opt/tests/passes/restructure_timing/`, each with the fault that makes it fail: a critical cone covered again and placed, a late leaf of an AND chain moved to the last gate, a late input of a chain of selects moved to the last cells by the sum-of-products form, which is taken because the slack of its cover is higher (and the chain as it stays without that form), a buffer read as a gate of its region, a cone cut at the region bound, a cover that is slower until the repair sizes it and is kept, a round taken back because it is not better, one taken back because its gain is within the band, one taken back for a design rule and one kept after the design-rule repair ran again behind the setup repair, a region that keeps its form because the arrival-driven form has no cover, one that keeps it because its sum-of-products form has no cover and its balanced form is no better, a round with a form that is taken back and runs again without the forms, where it is kept, an output above the band covered for area, a region left as it is because no usable cell covers it, a new cell kept inside the die, a met design left alone, and a met design whose `synth.dont_use` leaves no inverter. `tests/it/restructure_threads.rs` compares a kept round at one and eight threads.

**Measured, the phase off against on.** `cargo xtask bench corpus pnr --kit K --variant V --period-ps P --stop-after legalize_new --timing-steps timing_gp,timing_legal --threads 16`, from RTL, on six points of `ibex.minimal` and `cv32e40p.default` on ASAP7 and sky130. Each point runs five times, at the period and the period plus and minus 0.5 % and 1 %, inputs that should change the result little. The two arms are one binary and one flow: the arm on is the default, the arm off has `--set opt.restructure.enabled=false`, which leaves the phase out of the step `timing_gp`. A run misses its target by the negated worst slack after `timing_legal`, so the figure includes what legalisation does to the new cells. The figures are the median and the range of the five runs; CPU is that of the step `timing_gp`, peak memory that of the run. The two arms of a point ran on one host, the arm off first, at load averages of 4 to 20 at the start of a run; the slacks, the areas and the netlists do not depend on the host.

| design and kit, target ps | phase | missed by, ps | cell area um2 | step CPU s | peak memory GiB | rounds kept/taken back in each run |
|---|---|---|---|---|---|---|
| cv32e40p.default ASAP7, 1000 | off | 225.0 (216.3 to 239.7) | 2733.2 (2727.5 to 2735.5) | 64.6 (62.9 to 79.7) | 1.9 (1.7 to 2.1) |  |
| cv32e40p.default ASAP7, 1000 | on | 216.3 (203.2 to 231.8) | 2752.7 (2735.5 to 2758.9) | 149.3 (107.0 to 182.4) | 3.1 (2.4 to 3.6) | 0/1, 1/1, 1/1, 1/1, 1/1 |
| ibex.minimal ASAP7, 700 | off | 743.7 (739.3 to 772.0) | 1843.0 (1841.8 to 1847.8) | 111.5 (107.8 to 259.9) | 1.2 (1.1 to 1.8) |  |
| ibex.minimal ASAP7, 700 | on | 697.9 (677.8 to 743.1) | 1887.2 (1847.8 to 1923.0) | 322.8 (223.8 to 339.0) | 2.4 (2.2 to 2.7) | 0/1, 4/0, 1/1, 2/1, 4/0 |
| ibex.minimal ASAP7, 1000 | off | 399.1 (389.6 to 450.5) | 1946.6 (1850.1 to 1952.1) | 143.5 (128.6 to 161.9) | 1.6 (1.3 to 1.7) |  |
| ibex.minimal ASAP7, 1000 | on | 376.9 (346.8 to 443.6) | 1982.9 (1856.8 to 2016.9) | 358.4 (177.4 to 446.8) | 3.1 (1.8 to 3.4) | 4/0, 2/1, 0/1, 2/1, 4/0 |
| ibex.minimal ASAP7, 1300 | off | 149.4 (115.8 to 162.7) | 1852.2 (1832.9 to 1854.2) | 122.2 (106.8 to 232.2) | 1.5 (1.3 to 1.7) |  |
| ibex.minimal ASAP7, 1300 | on | 106.8 (77.6 to 114.7) | 1908.1 (1876.6 to 1909.2) | 289.6 (271.4 to 471.2) | 2.9 (2.7 to 3.6) | 2/1, 4/0, 2/1, 4/0, 1/1 |
| ibex.minimal ASAP7, 1600 | off | 0.0 (0.0 to 0.0) | 1819.0 (1791.2 to 1821.5) | 24.9 (20.0 to 32.0) | 0.6 (0.6 to 0.6) |  |
| ibex.minimal ASAP7, 1600 | on | 0.0 (0.0 to 0.0) | 1819.0 (1791.2 to 1821.5) | 24.0 (19.9 to 31.8) | 0.6 (0.6 to 0.6) | 0/0, 0/0, 0/0, 0/0, 0/0 |
| ibex.minimal sky130, 8000 | off | 85.8 (26.6 to 190.8) | 120869.7 (120428.0 to 122761.5) | 82.9 (47.1 to 220.8) | 1.0 (1.0 to 2.4) |  |
| ibex.minimal sky130, 8000 | on | 5.6 (0.0 to 56.4) | 120428.0 (119014.1 to 123676.1) | 127.5 (106.2 to 613.7) | 1.7 (1.6 to 4.6) | 1/0, 0/1, 3/0, 1/0, 1/0 |

The runs of a point are listed in the order of the periods: the target, plus 0.5 %, minus 0.5 %, plus 1 %, minus 1 %.

- **Met point.** At the point that meets its target the phase stops at its first read and the Verilog after `legalize_new` is the same in all five pairs.
- **Missed points.** The median is better with the phase at each of the five missed points. One pair of the twenty-five is worse, by 0.6 ps, where the arm off has a range of 23 ps. Paired, on less off, in ps: ibex.minimal ASAP7 at 700 ps 0, -65.9, -50.6, -41.4, -76.7; at 1000 ps -52.3, -14.6, 0, -39.0, -34.8; at 1300 ps -35.6, -52.6, -43.7, -38.2, -55.9; cv32e40p.default ASAP7 at 1000 ps 0, -22.3, +0.6, -21.7, -7.9; ibex.minimal sky130 at 8000 ps -85.8, 0, -183.4, -26.6, -81.9 (in each of the four pairs at 0 the only round is taken back). The range of the arm off is 23 to 61 ps on ASAP7 and 164 ps on sky130, so the gain of cv32e40p.default is inside it.
- **Area.** A pair adds -1.5 to 4.4 % of cell area; the medians of the points differ by -0.4 to 3.0 %. Five of the twenty-five pairs at the missed points add more than 3 %.
- **Legalisation.** On sky130 the median run meets its target after `timing_gp` and misses by 5.6 ps after legalisation.
- **Cost.** At the missed points the step takes 1.2 to 4.0 times the CPU time of the arm off in a pair, and the run 1.7 to 2.0 times the peak memory in the median.

**Measured, the second design-rule repair.** The table above is measured with a build that has no second design-rule repair. The same six points and periods were run with that build and with one that has it, both arms of a point on one host. In 29 of the 30 pairs no round ends its setup repair with more design-rule violations than before it, the second repair does not run and the Verilog after `legalize_new` is the same in both arms. The one pair that differs is ibex.minimal sky130 at 8040 ps, the run of the table whose only round is taken back: that round meets the target and has 18 violations on one net. With the second repair it is kept: the run misses by 0 ps after legalisation against 56.4 ps, with 0.1 % less cell area and 168.2 s against 166.4 s of CPU time in the step. For that point the five runs with the second repair miss by 0.0 ps in the median (0.0 to 7.4) and keep 1, 1, 3, 1 and 1 rounds with none taken back.

**Measured, the knob off.** The arm off of the table, thirty runs, gives the same Verilog after `legalize_new` in every run as a build whose flow does not have the phase in the step `timing_gp`, at the same points and periods.

**Measured, the sum-of-products form.** The command above, on six points of `ibex.minimal` and `cv32e40p.default` on ASAP7 and sky130, five periods each (the period and the period plus and minus 0.5 % and 1 %), with two builds on the commit 8fcf205c5 of main that differ in the form of this phase only: one without the sum-of-products form, the arm off, and one with `opt.restructure.sop` on. Both cover only the form of the netlist in the remap of synthesis (`opt.remap_timing.decompose` at `none`), so the pair is `opt.restructure.sop` off against on with that remap, and not with the default remap, where it was not measured. Neither build runs a round again without the forms. The worst slack is that after the last phase of the step `timing_legal`; the figures are the median of the five runs with the range in brackets, and CPU is that of the step `timing_gp`.

| design and kit, target ps | form | worst slack ps | cell area um2 | step CPU s | peak memory GiB |
|---|---|---|---|---|---|
| cv32e40p.default ASAP7, 1000 | off | -231.6 (57.1) | 2755.4 | 344.4 | 3.2 |
| cv32e40p.default ASAP7, 1000 | on | -222.1 (48.9) | 2769.0 | 377.2 | 3.7 |
| ibex.minimal ASAP7, 700 | off | -704.9 (58.0) | 1897.3 | 706.7 | 2.6 |
| ibex.minimal ASAP7, 700 | on | -698.5 (97.6) | 1909.0 | 618.1 | 2.9 |
| ibex.minimal ASAP7, 1000 | off | -386.6 (49.7) | 1932.8 | 853.9 | 3.5 |
| ibex.minimal ASAP7, 1000 | on | -354.0 (119.3) | 1932.8 | 889.1 | 3.5 |
| ibex.minimal sky130, 8000 | off | -10.0 (21.6) | 118989.1 | 465.9 | 2.4 |
| ibex.minimal sky130, 8000 | on | -11.9 (21.7) | 118403.6 | 289.4 | 1.9 |

- **Missed points.** The medians differ by +9.5, +6.4, +32.6 and -1.9 ps, each less than the range of the arm off at its point. Paired, on less off, in ps, periods in rising order: cv32e40p.default ASAP7 at 1000 ps +7.4, -0.5, +9.5, +11.5, -0.8; ibex.minimal ASAP7 at 700 ps 0, +2.2, +15.4, +39.7, +2.0; at 1000 ps -61.9, +64.1, +20.0, 0, +2.9; ibex.minimal sky130 at 8000 ps 0, +0.2, -11.6, 0, 0. Eleven of the twenty pairs are better, five are equal and four are worse; one of the four, -61.9 ps, is larger than the range of the arm off (49.7 ps), as is one of the gains.
- **Met points.** At ibex.minimal ASAP7 at 1600 ps and sky130 at 13000 ps the slack and the cell area are the same in all ten pairs.
- **Cost.** The medians of the cell area differ by -0.5 to 0.6 %, those of the CPU time of the step by 0.62 to 1.10 times and those of the peak memory by 0.80 to 1.16 times, with no direction.

The form of this phase alone does not separate from the range of the runs. It stays on because its median is worse at no point by more than a tenth of that range, a form that loses costs its cover only, and the pass cases show what it reaches and the other forms do not: a late input of a chain of selects.

**Measured, threads.** ibex.minimal on ASAP7 at 1000 ps, one host, back to back: the default at 16 threads, the phase off at 16, the default at 1, the phase off at 1, the default at 16 again (load average at the start 12.4 to 13.8). The Verilog after `legalize_new` is the same in the three runs of the default. The step `timing_gp` of the default takes 77.8, 190.2 and 79.4 s of wall time and 438.0, 189.7 and 457.5 s of CPU time at 16, 1 and 16 threads, and the run 3182, 3136 and 3099 MiB at its peak; with the phase off it takes 30.5 s and 173.0 s of CPU time at 16 threads and 81.7 s at one, and the run 1642 and 1601 MiB. The parallel efficiency at 16 threads is 0.35 to 0.36 with the phase and 0.35 without it (CPU time over wall time times threads), and 16 threads are 2.4 times as fast as one with the phase and 2.7 times without it: the step is the setup repair, whose search is serial between its parallel reads, and the phase adds more of the same.

The step `timing_gp` at 1 and at 16 threads with the forms, against a build of main without them, is in "Measured, threads and the cost of the comparison" on [Mapping with timing](/design/frontend-and-synthesis/timing-driven/mapping-with-timing/): the result is the same at both thread counts with and without the forms.

## Repair rounds

**Decision.** After its rounds of covers the phase runs repair rounds: the design-rule repair and the setup repair run again on the design as it is, with no cover before them. `opt.restructure.repair_rounds` is the most of them, 3 by default; 0 runs none, and the flow of a design is then the same as without the option. A round of covers ends on the repair of its block; a repair round is that repair once more, without the covers. The default is a cost cap: each kept round costs about one run of the phase `setup` and some cell area, and three rounds keep the phase within about twice its time without them where every round is kept. The open points below do not decide the default: their results stay inside the spread of the flow with it. It is set for a design where the first call of the repair leaves room, a tight target on a library whose cells come in many sizes, where each of the first rounds still raises the worst slack; no open point is such a design.

**Why a new call can gain.** A call of the setup repair ends on the state of its search: the endpoints it left after `opt.repair_timing.stuck_passes` passes, the stall rounds it used, its patience and its best state. A new call builds that state again from the design the last call left, so an endpoint it parked is worked again with the moves of the design as it is now. This is an iterated local search [@lourenco03] with a new start and no perturbation: the local search is the repair, and the design it ends on is the start of the next call. A local minimum of the sizing moves is a limit of those moves, not of the design [@coudert97].

**A repair round is a block.** It has the mark of the journal, the passes `repair_design` and `repair_setup`, and the judge of a round (step 6 above): kept when the worst slack rises by more than `opt.repair_timing.wns_band_pct` percent of the shortest clock period, or the design meets its timing, and the design has no more design-rule violations than before the round. A round whose setup repair leaves more violations gets the design-rule repair once more (`OPT0259`) and is judged again. The first round that is not kept is taken back through the journal with the notes of its repairs and ends the repair rounds (`OPT0257`, `OPT0258` for the design rules), so a design where a new call finds nothing costs one call. A kept round is `OPT0256`; `OPT0260` says that the limit ended rounds that still gained.

```mermaid
flowchart TD
  rounds["Rounds of covers end"] --> met{"Met, or no worst slack?"}
  met -->|yes| none["No repair round"]
  met -->|no| mark["Mark of the journal"]
  mark --> rep["repair_design, repair_setup, repair_design again when a rule broke"]
  rep --> judge{"Worst slack above the band, no new rule violation?"}
  judge -->|no| back["Take the round back, end"]
  judge -->|yes| keep["Keep"]
  keep --> done{"Meets, or the limit reached?"}
  done -->|no| mark
  done -->|yes| fin["End"]
```

**Where it does not run.** No repair round runs when the rounds ended on a design that meets its timing or has no worst slack, and none starts once the worst slack is at or above zero. The repair rounds end on `met`, `no_gain`, `rules` or `limit` (`repair_stop` of the output; `off` when the option is 0, `none` when the rounds ended on a design with no slack to gain and `no_slack` when the placed timer has no worst slack at the start of a round).

**Parallel and serial.** The rounds are serial and inherently ordered: each starts from the design the last one left. The cost of a round is its repair, which has the parallel structure of the setup repair, plus two reads of the judge, each one pass over the nets of the design. A round costs about one run of the phase `setup`. Peak memory is that of the repair and its notes, held until the round is judged.

**What would change it.** The option is a cost cap, not a target: the rounds end by themselves on the first one that does not gain. The cap goes down, or to 0, when a measurement shows a missed point where the worst slack after legalisation is worse with the rounds by more than the spread of the runs without them, or where their cell area is not wanted for the gain. It goes up when a design keeps all three rounds and a fourth is worth its time. The rounds have no stop on a small gain besides the band of the judge: on the few points where several rounds are kept, the gain does not fall steadily from round to round, and a round with a small gain is followed by one with a larger gain, so a threshold would end the rounds early. The repair rounds are removed when a single call of the setup repair with a larger budget (`opt.repair_timing.patience`, `opt.repair_timing.max_passes`, `opt.repair_timing.stall_rounds`) gains the same for less time. A design where a kept repair round is followed by another that gains only after a change of the design before it (a perturbation, as in iterated local search [@lourenco03]) is the case for adding one.

**Measured, the repair rounds off against on.** The command of "Measured, the phase off against on", five points, five periods each (the period and the period plus and minus 0.5 % and 1 %), `opt.restructure.repair_rounds` 0 against 6 from one binary, back to back on one host per period, 16 threads, one run each; the figures are after `timing_legal` on the placed timer. A positive pair is a higher worst slack with the repair rounds.

| point | pairs of the worst slack in ps | repair rounds kept per run | achieved period, median, 0 and 6 | cell area, median pair | flow CPU, median pair | flow wall, median and largest pair | peak RSS in MiB, 0 and 6 |
|---|---|---|---|---|---|---|---|
| ibex.minimal, ASAP7, 700 ps | -0.1, +4.6, -3.6, +7.6, +5.2 | 1, 2, 2, 1, 1 | 1209.0, 1203.8 | +0.14 % | +10.2 % | +6.1 %, +13.5 % | 5725, 5733 |
| ibex.minimal, ASAP7, 1000 ps | 0, 0, 0, +2.8, +1.8 | 0, 0, 0, 1, 2 | 1254.0, 1252.2 | 0 % | +1.8 % | +2.1 %, +8.9 % | 3601, 3709 |
| ibex.minimal, ASAP7, 1600 ps (met) | 0, 0, 0, 0, 0 | none runs | 1600.0, 1600.0 | 0 % | -1.7 % | +0.9 %, +1.9 % | 629, 629 |
| cv32e40p.default, ASAP7, 1000 ps | -4.0, +1.1, 0, +5.8, +5.6 | 1, 2, 0, 1, 1 | 1146.4, 1140.8 | +0.13 % | +13.1 % | +12.4 %, +15.3 % | 3347, 3330 |
| ibex.minimal, sky130, 8000 ps | 0, 0, 0, 0, 0 | none runs | 8000.0, 8000.0 | 0 % | +0.7 % | +1.8 %, +3.1 % | 952, 951 |

The worst slack of the runs without the repair rounds spans 84 ps over the five periods at ibex.minimal 700 ps, 128 ps at 1000 ps and 38 ps at cv32e40p.default, so no pair is outside the spread of the flow: the open points do not move. A pair differs exactly where a repair round is kept, in eleven of the fifteen runs at the missed ASAP7 points: eight are higher by 1.1 to 7.6 ps and three are lower by 0.1 to 4.0 ps after the legalisation, although each kept round raised the worst slack on the global placement. The met point runs no repair round, and neither does the sky130 point, whose design meets its timing on the global placement; both give the same result in every run. `synth.check` proves every output in every run of both arms. No run keeps more than two repair rounds, so 2, 3 and 6 give the same result on these points: ibex.minimal at 700 ps and cv32e40p.default at 1000 ps were run again with 0, 2 and 3 (five periods, back to back) and every figure but the time is the same to the digit. With the default of 3 the flow wall is +6.0 % (largest pair +14.1 %) and the flow CPU +9.0 % at ibex.minimal 700 ps, and +10.9 % (+12.0 %) and +11.8 % at cv32e40p.default; the peak memory is the same within 1 %. A round that is not kept costs one call of the repair: in single steps from the state after the rounds of covers, the first repair round ends inside the band of the judge at cv32e40p.default 1000 ps (-131.757 against -131.801 ps) and below the state before it at ibex.minimal 990 ps (-222.1 against -220.7 ps), for 4 to 12 s. The driver of the rounds is serial and the repair inside a round is the pass `repair_setup` unchanged, so its figures at 1 and 16 threads are those of "Measured, threads"; a kept round gives the same output at one and eight threads (`tests/it/restructure_threads.rs`).

## Revisit when

The second run of a round without the forms is part of the default of the measurement of the forms on [Mapping with timing](/design/frontend-and-synthesis/timing-driven/mapping-with-timing/) and is not measured alone. A measurement that counts the rounds it runs and the rounds it keeps changes it: when it keeps no round at the measured points it goes, and when a round with a form that is kept loses against the same round without one, the two rounds are compared after their repairs, at the cost of a second repair.

`opt.restructure.sop` stays on while no measurement shows a loss. A measurement of the knob off against on with the default remap of synthesis, on the points above, changes it: off by default, and the knob and its form in this phase removed, when the median of the worst slack after legalisation is worse with the form at a missed point by more than the range of the runs without it.

The phase stays on while, on the measurement above, the median of the worst slack after legalisation is better with it at every missed point, no pair is worse by more than the range of the five runs without it, and a design that meets its timing is not changed. A design class where one of these fails turns it off for that class or by default.

The known cost is the open item. A round should take clearly fewer passes of the setup repair than the repair before the phase. Today it takes about as many:

- **The cost of a round.** Each new cell is sized by a pass of its own, and a pass is one edit and one update of the timer. On ibex.minimal ASAP7 at 700 ps the phase `setup` is 577 passes and 115 s of CPU time, and four rounds at the 2 % band are 2083 passes and 395 s, of which the covers are 11 s. The cost follows the cells the covers replace, so the band bounds it. The candidate that would cut it is sizing the critical new cells in bulk before the repair of a round: only the new cells below the worst slack before the round, since sizing every new cell costs area that the repair does not give back (see the decision above).
- **The cover model.** It prices every cell family at one gain. A complex gate whose largest drive cannot reach that gain at its real load is priced too fast, so a cover takes complex gates on the worst paths where simpler cells sized by the repair would be faster. A model that prices a family at the drive it can reach at its load changes this (the extension point `sc_synth::MatchDelay` below). The fanout term of the gain line does not: it prices a load as buffer stages and leaves the choice of the family as it is.
- **Legalisation.** The new cells are placed at centroids, not on sites. Where legalisation moves them far, a part of the gain after `timing_gp` is lost at the end, as on sky130 above.

## Extension points

| Point | Interface | Other published strategies it leaves open |
|---|---|---|
| The timer of a round | `sc_timing::RegionTimer` | A routed timer, a timer with a clock tree |
| The cover model | `sc_synth::MatchDelay` | Liberty tables at the load, a model that prices a family at the drive it can reach |
| The form of a region before its cover | `sc_synth::Decompose`, `sc_synth::Form` | Structural choices, cuts of more than six leaves |
| The repair of a round | the passes on `sc-pass` | An area recovery after a kept round |
