---
title: Mapping with timing
description: The delay of a match, the structural load model, the delay-ranked cuts and passes, area recovery under required times, the critical-set selector, scope and splice, shared modules, register builds, K covers per node and the cover objectives.
---

This page states the design the code follows; part of it is built. The area mapper is on [Technology mapping](/design/frontend-and-synthesis/technology-mapping/): priority cuts ranked by area flow, an area-flow pass and two exact-area passes, with the smallest cell of each class.

**Built.** The delay cover is the cover engine under two objectives, `DelayFirst` (pass D) and `UnderRequired` (the area-flow and exact passes under required times), and the one timed map is the scoped remap: `map.scope = critical | noncritical` with the critical-set selector, the region cover and the splice, read from the netlist as it is now. The engine keeps a mark for each used phase, the arrival, and an exact pass takes a change only when the objective admits the mark it gives. Times are integer femtoseconds. The delay of a match is `CellLine`, the default `MatchDelay`, with the structural load and the fanout term; the wire term reads the wire model. Knobs: `map.gain`, `map.fanout_term`, `map.relax` (`slack`, `per_output`) and the scope knobs below. There is no whole-design delay map, no load rounds and no timer rounds.

**Not built yet.** The library view, `ModuleTimes` slack and WNS, register builds on the model, K covers, `area_delay`, `map.tie_tolerance` and the read-back stamps. One simplification of the built part: the leaves of a symmetric cell keep the wiring of the area mapper (the lower node on the lower pin), so a late leaf is not moved to a faster pin; arrivals are exact for that wiring.

## Decision

### The default flows map once, for area; the timed map is the scoped remap

The default flows run the area map and no map for delay. The only timed map is the scoped remap: it covers the gates that limit timing for delay and the other gates for area, under the arrival at the inputs and the required time at the outputs of each region, so logic that has slack keeps the area choices of the area cover. A map of the whole design for delay covers every module again under the required times and undoes those choices.

The cover engine has one forward pass, one reference count and one exact pass for every objective. The area objective keeps nothing next to the counts. The two delay objectives value a phase by the pair of arrival and area flow. Pass D takes the earlier arrival and breaks ties by the area flow. The area-flow and exact passes treat a candidate whose arrival misses the required time of its node and phase as no candidate and take the least flow among the others. Between the passes the required times go backwards over the chosen cover, and a forward check after each pass tests every output against the time it is held to (`SYN0411`).

### Time unit

Every arrival, required time and delay inside the mapper is an `i64` in femtoseconds. Library delays (`f64` picoseconds) are rounded once per table entry and timer view times once at the entry, both round-half-even. An infinite required time is `i64::MAX`; additions and subtractions saturate. $\mathrm{arr} + d \le \mathrm{req}$ and $\mathrm{req} - d$ are then exact, so the incumbent of a node always meets the required time computed from it and no pass makes an output late by rounding.

### Library view

The mapper reads an explicit library view: the set of usable cells, given by the threshold-voltage classes allowed and by `dont_use`. The view is an input of the pin-delay table and of matching, and it is recorded per run in the step record (class list and hash). By default it holds every usable cell of the loaded libraries. Kits with several threshold-voltage flavours of each cell need it so that a run states which flavours it priced and placed (knob `map.library_view`).

### Delay of a match

The trait `MatchDelay` gives the delay of a match per pin and the cost of its fanout, both for a given load:

- `pin_delay(cell, pin, load)`: the delay of the arc from `pin` to the output of `cell`;
- `fanout_delay(load, cell)`: the delay of the fanout of a candidate whose root cell is `cell`.

The default implementation is the gain-based line of the cell that the cover places. For each usable cell and input pin, $d = p + g\,h_t$: the logical-effort line of the cell's fitted plane at the reference slew (see [Delay model](/design/library-and-delay/delay-model/)), at the target stage gain `h_t` (`map.gain`, default 4, the fanout-of-4 point [@sutherland99]), the larger of rise and fall. It ignores `load` in `pin_delay`. Per NPN class the mapper uses the smallest usable cell of the view, the one it places. A table per module holds `d` per cell and pin, and the NPN wiring of a match gives the pin of each leaf, so arrivals are exact per pin. Inverters of a phase cost their own `d`.

The default model assumes that buffering and sizing hold each stage near `h_t`; that step is required after delay mapping (see [Sizing and buffering](/design/frontend-and-synthesis/timing-driven/sizing-and-buffering/)). The verdict is always the timer on the netlist.

**The gain of a cell (`map.cell_gain`).** With `target`, the default, every cell is priced at `h_t`, whatever its load. With `load` a pin is priced at the gain its load gives: $d = p + g\,h$ with $h = C / C_{in}$, `C` the structural load of the node and $C_{in}$ the capacitance of the pin, held between 1 and `h_t` while the largest cell of the sizing family of the cell reaches `h_t` at `C` [@sutherland99]. Sizing brings a stage down to the target gain and no further. A cell of the smallest size on a net with one small sink runs below the target gain and cannot be made smaller, so the line at `h_t` prices a single-stage cell too slow there against a cell with an inner stage (an AND-OR cell against the AND-OR-invert cell, an AND against a NAND). The lower bound of 1 says that a stage on a late path drives at least its own input capacitance, because its sinks are sized with it. Above the reach of the family the price is that of the timer that judges the cover. Without the fanout term (the placed restructuring, whose nets have their buffers) the largest cell of the family drives the load itself, on its own line at `C`. With the fanout term the judge is the timer's gain mode, which has an ideal buffer tree above the reach and never a driver alone, so the largest cell is the root of the tree at `h_t`; the fanout term is then part of the pin delay, and its stages are counted from the largest cell of the family, as the timer's gain mode counts them. A price below the tree there is a price the judge does not confirm. The family is the one of the sizing (`sc_buffer::Sizes`), among the usable cells. The arcs of a cell with several outputs are priced the same way. A load of 0 is a load: an output with no sink is priced at gain 1. The knob is read by the scoped map, the remap of synthesis and the placed restructuring. It is off by default: see "The gain of a cell" under Evidence.

### Load and fanout term

One structural load model serves every pass and the cut enumeration, so arrivals and required times of all passes agree:

- The load of a node is $C = s\, C_{ref} + C_{pts} + C_{wire}$. `s` is the number of logic sinks of the node in the Bit IR. `C_ref` is the reference input capacitance, a parameter of the `MatchDelay` model (default: the smallest input pin capacitance of the smallest usable 2-input AND cell). `C_pts` is the pin capacitance of the node's cut-point sinks: the library capacitance of each input pin of a flop, latch, clock gate, fixed cell or tri-state cell that the node drives, and for output ports and instance inputs the load the timer view gives outside the module (the `set_load` of a top port, the input pins behind an instance or behind an output port of the module, as the timer sees them, the late load of the larger edge), shared among the port and instance sinks of the literal. A port or instance sink without a timer view load counts as one `C_ref`. `C_wire` is the capacitance that the wire model returns for the net's shape (sink count, pin capacitance and, when known, sink positions). Both phases of a node take the same structural load.
- The fanout is costed per candidate: `fanout_delay(C, cell)` takes the candidate's own root cell. In the default model, when $C > h_t\, C_{in}$ with `C_in` the largest input pin capacitance of that cell, the root gets the delay of an ideal buffer tree: `n` stages of the reference buffer at `h_t`, `n` the smallest integer with $C_{in}\, h_t^{n+1} \ge C$ [@sutherland99; @rezvani03]. The count uses repeated multiplication, so it is the same on every platform. One function computes the stage count for the mapper and for the timer view's `gain` mode.
- A wire with resistance adds the lumped delay $R_{wire}\left(\frac{C_{wire}}{2} + C_{pts} + s\, C_{ref}\right)$.
- Cover reference counts are not used for the load. The real loads are the job of buffering and sizing; the term tells the cover what they build.

A select that drives thousands of loads is then not costed as one stage.

### Arrival of a candidate

The maximum over its leaves of the leaf arrival plus `pin_delay` of that pin, through the NPN wiring, plus `fanout_delay` of the root. Arrivals at cut points come from the [timer view](/design/frontend-and-synthesis/timing-driven/slack-and-wire-models/).

### Cuts

In a delay cover cuts are ranked by arrival, then area flow, leaf count and leaf IDs [@mishchenko07]. Area mode keeps today's ranking.

- The cut arrival uses the cell the cover places, pin-blind: the latest leaf arrival plus the slowest pin of that cell, plus one inverter when no match of that cell gives the node without a negated input or output. It is an estimate for the ranking, not a bound of the arrival the cover computes: the inverter is priced at the load of the node without its own fanout term, and an input inverter at the load of the node instead of its leaf. A cut whose function is a wire or a constant has no cell and ranks last. Cell, slowest pin and inverter are found once per truth table.
- The node arrival during enumeration is the arrival of its best-ranked cut plus the node's fanout and wire term, as in the cover.
- The best area-flow cut of each node is always kept (the area slot). Like the fanin cut, it replaces the worst kept cut, so a node keeps at most `priority_cuts` + 1 cuts, the trivial cut included. When both are missing they take the last two places; with `priority_cuts = 1` the fanin cut wins. The area flow of a node is the least of its kept cuts.
- `CutRank` selects the ranking: `Area`, or `Arrival` with or without the area slot. A scoped map uses `Arrival` with the slot.
- The cut arrival is an `i32` in femtoseconds in the padding of the cut record, which keeps its size.

### Passes

1. **Pass D, delay-optimal.** Per node and phase, the candidate of least arrival; ties by area flow, then candidate order. Pass D alone is the delay-optimal cover under the model [@kukimoto98].
2. **Required times.** At cut-point outputs, from the timer view. When pass D misses the required time of an output, the required time of every output of the module or region moves later by the largest miss (`map.relax = slack`, section "Relaxing the outputs a cover cannot meet"); the missed outputs are counted in a note per module. Required times propagate backwards over the chosen cover in reverse topological order, per phase: $\mathrm{req}(\mathrm{leaf}) = \min_{\mathrm{user}} \left(\mathrm{req}(\mathrm{user}) - d(\mathrm{pin})\right)$.
3. **Area recovery under required times.** The area-flow pass, then the two exact-area passes, each choosing per node among candidates whose arrival meets the node's required time. The incumbent always qualifies. A node newly used in a pass has an infinite required time until the next backward pass; its users check it on its actual arrival. Arrivals and required times are recomputed after each pass [@mishchenko07b; @chen04; @manohararajah06]. With infinite required times these are today's passes on the delay-ranked cuts.
4. **Forward check.** After each pass every output meets its required or relaxed time. A miss is an error code, not a fallback.
5. **Groups.** With `map.multi_output = on` a cell with several outputs (a full or half adder) is a candidate of both its roots. A root on it arrives at the latest over the inputs its output depends on of leaf arrival plus the arc from that input pin to that output pin, plus the fanout delay of the cell at the load of the root; the required time of a used root goes back to the leaves through the same arcs. Pass D and the area-flow pass judge each root on its own arrival; an exact pass decides the group at its later root and takes a state only if every used root meets its required time and the earlier root is no later than before. Groups are not taken by the scoped maps.

Ranking compares integers for times and `f64::total_cmp` for area. A cell without a usable line or area is not a candidate, so no NaN reaches a ranking.

```mermaid
flowchart TD
  view["Library view: usable cells"] --> md["MatchDelay: pin delay, fanout delay"]
  prov["Timer view: arrivals, required times, slack, WNS"] --> cuts["Cuts ranked by arrival, area slot"]
  md --> cuts
  cuts --> d["Pass D: least arrival"]
  d --> req["Required times, relax missed outputs"]
  req --> af["Area flow under required times"]
  af --> ex1["Exact area under required times"]
  ex1 --> ex2["Exact area under required times"]
  ex2 --> chk["Forward check"]
  chk --> splice["Splice into the netlist"]
```

### Objectives

An objective of the cover engine gives the value of a phase, how a candidate is made from the values of its leaves, which of two values is better, the own cost the exact passes add up, and the mark of a used phase with the rule that admits it. The area objective is the area flow with exact area; `DelayFirst` and `UnderRequired` are the delay objectives above. A new objective implements the trait and the engine is not touched.

- Ranking compares two candidate values. A value of a delay objective holds the arrival and the area flow.
- The admission rule of `UnderRequired` is the feasibility rule: the mark of a phase meets the required time of its own, and the inverter that reads it still meets the required time of what the inverter feeds.
- The exact passes in rounds need the area objective: they are bound to `Mark = ()`. A delay cover runs on a region, or on one module among others, and its exact passes are serial.

### Times per module

The command asks the timer view serially, before the parallel module tasks, and hands each task a plain `ModuleTimes`: arrival per input literal and required time per output literal in femtoseconds; on every delay run also the WNS and, optionally, the slack per node; optionally the position of each cut point. Tasks never hold the timer view and stay pure functions of their inputs.

- **Scenarios.** Per cut point the maximum arrival and the minimum required time over scenarios. With one scenario this is exact; with several it is pessimistic.
- **Delay mode.** Mapping runs ask the timer view in `gain` mode: on a flat design the boundaries are registers and ports, whose times hardly depend on the mode, and on a hierarchical one the `nldm` budgets of an unbuffered first netlist are dominated by fanout slew. X8 (below) keeps `gain`; the S1 gate confirms it from the correlation after place and route.
- **Missing values.** A missing arrival is 0 and counted in the relax note; an infinite required time is unconstrained.
- **Positions.** Cut-point positions in `ModuleTimes` and sink positions or a bounding box in the wire model's net shape are empty before placement. A wire-length term of the candidate view reads them when the mapper runs after a trial placement.

### Experiment decisions

Measured on ibex-small (the Yosys netlist of the frontend corpus design of that name, at the commits `12fe8c10a6f`, `107f9dcd196` and `445d8bbc365` of the lines below) with our timer only (see Evidence); the placed-and-routed verdict and metric C wait for the OpenROAD and OpenSTA harness.

- **X1, cut ranking.** Arrival ranking with the area slot stays the default. Arrival ranking alone meets the loose-constraint area gate on ibex-small (+0.74 %) but the slot uses 0.2 to 0.7 % less area at every period at equal or better WNS; ranking per node by the first netlist's slack keeps the area cover at the design period but loses up to 61 ps of WNS against the slot at tight periods. Map CPU does not differ measurably.
- **X2, target gain.** `map.gain` stays 4: gains 3 to 6 differ by less than 0.5 ns in gain-mode WNS, and area grows with the gain.
- **X8, regime of the timer.** Required times come from the timer view in the gain regime. The table regime (`nldm`) on the unbuffered first netlist relaxed 2700 to 3000 outputs even at the design period and gave a worse WNS at more area, so synthesis does not read it.
- **X4, load and wire term.** `map.fanout_term` stays on, with cut-point sinks at their own pin capacitance. With arrival-ranked cuts it gives a better gain-mode WNS than no fanout term at 17.5, 10, 8 and 6 ns (by 0.15 to 0.63 ns; 54 ps worse at 12 ns) for 2.4 to 4.3 % more area at 12 to 6 ns (equal at 17.5 ns). Against cut points at `C_ref` it gains 0.10 to 0.19 ns at 10 to 6 ns and loses 0.26 ns at 12 ns, for up to 0.4 % more area. The wire term waits for a wire model with a wire; S2 buffering and sizing can change the balance.
- **X9, relaxing missed outputs.** `map.relax` is `slack`; the decision and its measurement are the section "Relaxing the outputs a cover cannot meet".

### Relaxing the outputs a cover cannot meet

**Decision.** When pass D misses the required time of an output of a module or region, the required time of every output moves later by the largest miss of pass D, which is the worst slack of the delay-optimal cover (`map.relax = slack`, the default; `Relax::Slack`, `relax` in `map/timed.rs`). An output that pass D meets may be slowed by the area recovery down to that worst slack and no further. An output with no required time stays unconstrained, and a region with no miss keeps its required times. The other value, `per_output`, relaxes each missed output to its own pass-D arrival and leaves the required times of the others: every missed output keeps its delay-optimal arrival. The stage `remap` of `synthesize`, the scoped stage `map` and the phase `restructure` of `optimize` read the knob through one function (`Relax::of_knob`).

**Why.** The mappers the passes come from require every output at the latest arrival of the delay-optimal mapping and recover area under those times [@mishchenko07b; @chen04]. They have one required time for all outputs, so the latest arrival and the common required time moved by the worst miss are the same time, and the LUT cover of the engine, which requires every output at time zero, is unchanged by the choice. A region of the remap has a required time for each output, read from the timer, and there the two differ. Moving every required time by the worst miss keeps the order of the outputs. Holding every output to the latest arrival does not: an output with an early required time may then be slowed until it arrives with the latest one, so it ends with less slack than the worst output of pass D, and the area recovery makes a path worse than the one the delay-optimal cover was limited by. With the move by the worst miss no output of a cover ends below the worst slack its delay-optimal cover reached, and every output with more slack than that still gives area back. `per_output` gives no area back on a missed output; its cost is in the table.

**Measured.** `cargo xtask bench corpus pnr --kit K --variant V --period-ps P --stop-after legalize_new --timing-steps timing_gp,timing_legal --threads 16`, from RTL, five periods a point (the period and the period plus and minus 0.5 % and 1 %), the arms of a period back to back on one host. The arm `latest` is main at commit 4e14dc899f, where a region with a miss held every output to at least its latest pass-D arrival; `slack` and `per_output` are the two values of the knob on the same commit with this rule. The achieved period is the period less the negative worst slack after the last phase of the step `timing_legal`, the area that of the cells after it; median and range of the five runs. The columns against `latest` are over the pairs of a period: the median difference of the achieved period with the number of the five periods at which the arm is faster, and the median difference of the area, so they are not the differences of the medians beside them. The CPU time is the median of the five runs of the arm.

| design and kit, target ps | arm | achieved period ps | against `latest`, ps | cell area um2 | area against `latest` | flow CPU s |
|---|---|---|---|---|---|---|
| ibex.minimal ASAP7, 700 | latest | 1266.1 (1251.8 to 1272.6) | | 1888.7 | | 956 |
| | slack | 1209.0 (1163.0 to 1257.2) | -63.7, faster in 5 | 1964.6 | +2.6 % | 1301 |
| | per_output | 1275.9 (1217.7 to 1300.5) | +24.1, faster in 2 | 2018.5 | +6.6 % | 1115 |
| ibex.minimal ASAP7, 1000 | latest | 1291.6 (1247.3 to 1297.6) | | 1929.3 | | 1228 |
| | slack | 1254.0 (1215.5 to 1353.6) | -39.5, faster in 3 | 1893.9 | -1.4 % | 1308 |
| | per_output | 1246.3 (1235.9 to 1279.1) | -26.7, faster in 5 | 2114.9 | +9.3 % | 1286 |
| cv32e40p.default ASAP7, 1000 | latest | 1144.5 (1129.3 to 1169.8) | | 2705.5 | | 730 |
| | slack | 1146.4 (1128.5 to 1169.8) | -16.0, faster in 3 | 2714.9 | +0.5 % | 765 |
| | per_output | 1121.4 (1100.2 to 1157.0) | -29.1, faster in 5 | 2923.8 | +5.8 % | 781 |
| ibex.minimal ASAP7, 1600 | latest | met in 5 of 5 | | 1687.4 | | 305 |
| | slack | met in 5 of 5 | | 1683.8 | -0.2 % | 317 |
| ibex.minimal sky130, 8000 | latest | met in 3 of 5, worst miss 15.0 | | 115449.5 | | 649 |
| | slack | met in 2 of 5, worst miss 9.8 | | 114046.9 | -1.0 % | 579 |

`synth.check` proves every output in every run, with none unproved and none different. The hosts were shared, at load averages of 10 to 38, so the CPU times are no more exact than one run of each arm on one host.

- **Where it acts.** On `ibex.minimal` ASAP7 at 700 ps `slack` is faster at every period, by 5.1 to 103.1 ps, for 0.5 to 5.2 % more cell area. At 1000 ps it is faster at three periods (by 39.5 to 82.1 ps) and slower at two (by 9.7 and 79.6 ps); on `cv32e40p.default` it is faster at three (by 16.0 to 29.4 ps) and slower at two (by 4.6 and 40.6 ps), and the ranges of the two arms cover each other. At those two points the result is the same within the spread of the flow, with the median on the side of `slack`.
- **The slow run.** The run of `slack` on `ibex.minimal` at 1000 ps that ends at 1353.6 ps loses in the placed restructuring and not in a cover: its first round takes the worst slack from -365.4 to -340.2 ps, leaves three design-rule violations on the nets it touched, and is taken back, and the rounds end (`OPT0167`). The synthesis remap of that run ends 20 ps better than that of `latest`.
- **Met points.** `ibex.minimal` ASAP7 at 1600 ps meets in every run of both arms and is 0.2 % smaller with `slack` in the median (-0.4 to +0.3 % over the five periods). `ibex.minimal` sky130 at 8000 ps is at its limit: both arms end within 15 ps of the period, three runs of `latest` and two of `slack` meet it, and the median area is 1.0 % smaller with `slack`.
- **Against `per_output`.** `per_output` is faster than `latest` at every period of two points and slower at three periods of the third, and it costs 5.8 to 9.3 % of cell area in the median where `slack` moves the area by -1.4 to +2.6 %.
- **Cost.** Over the pairs of a period the flow takes 9 to 18 % more CPU time in the median at the three points that miss (the medians of the arms in the table differ by 5 to 36 %), and the wall time of a run grows by 8 to 20 %: the covers recover less area, so more rounds of the remap and of the placed restructuring are kept. The largest peak memory of a run at those points is 3.2 to 5.6 GiB with `slack` and 2.8 to 3.2 GiB with `latest`.
- **Not measured.** The total negative slack: an output whose required time is later than the latest arrival moves by the worst miss too and may end below zero where it was met. A relaxation between the two values (a share of the worst miss), and the rule on a design with several clocks, where the worst miss of a region is that of one clock and moves the required times of the others too.

**What would change it.** A point of this measurement where the median with `slack` is worse than the range of the arm it is compared with, or a design that meets its period and grows: the relaxation is looked at again. A region whose outputs belong to clocks of very different periods may want the worst miss of each clock. A judge of the placed restructuring that drops the one region whose cover breaks a design rule, in place of the round, would take the slow run of the table away and is a change of that phase, not of the relaxation.

### Critical-set selector

One selector picks the critical gates for the scope and for the slack classes of the objective (`map.critical`):

| Mode | Picks |
|---|---|
| `slack` | Gates whose output slack is below `map.critical_slack` |
| `wns_range` (default) | Gates whose slack is at most `WNS + epsilon`; none when the worst slack is zero or more |
| `percent_cells` | The `map.critical_percent` percent of gates with the worst slack (rounded up), ties by instance ID |

The epsilon of `wns_range` is `map.critical_range` times the delay of the worst path (its arrival at the endpoint less the arrival at its first pin), halved once for each halving of the worst slack below `map.critical_narrow` times that delay (see "The band and the clock period"). The method takes the measured error of the timer of the step's model [@singh88]: a mapped gate whose slack is within that error of the worst may be the worst. The knob sets the epsilon (see "Epsilon of the critical band" for the measured error of the step model, which is not used): the note is `SYN0461` when it is given and `SYN0465` when the registered 0.03 applies, and it says how often the band was halved. The slack of a gate is the timer view's slack at its cover root; the WNS is the worst gate slack of the design. A gate without a finite slack is never picked by `slack` or `wns_range`.

### Scope and splice

`map.scope = all | critical | noncritical`. A scoped map reads its regions from the netlist as it is now, never from a table of an earlier map, so it works after `design.flatten`, a resize or a buffer step.

- **Gates.** A gate is a library cell whose name is `g<k>` (the part after the last `/` of a flattened name), whose Liberty function is a truth table of one to six inputs (a cell with several outputs counts once), that is neither a buffer nor a tie cell and is not a cell the RTL instantiated. Every other cell, a buffer included, is a leaf. A gate that was resized or swapped is read with its master as it is now.
- **`critical`.** The seeds are the gates the selector picks. The region is the seeds plus `map.scope_halo` levels of the gates that drive their inputs (default 1), so the cover can restructure: the epsilon-critical network of [@singh88]. The region is split into the components connected by gate to gate nets.
- **`noncritical`.** The seeds are the gates the selector leaves, never a cell with two outputs; no halo, no groups. Buffers are leaves, so the remap does not undo buffering. After the splice the timer view is refreshed and the worst slack before and after is reported.
- **Balanced regions.** A component above `map.region_cost` (the cost of a gate is one plus its pins) is cut by logic level into parts of about that cost. A net between two parts is a leaf of one and an output of the other, with times from the timer view. Many small parts keep the threads busy. The default is 20000, not measured (first runs are below).
- **Region read.** One scratch Bit IR per region: an input per leaf net (a tie cell output is a leaf, a constant net is a constant), the logic of each gate from its Liberty function, tagged with the datapath region of the instance, and an output per root net that a pin outside the region or a port reads. The region has its own literal table, sized by the region. Two nets that compute one function (duplicate logic) each get a node of their own, so they stay apart and the cover may merge them; the splice keeps both output nets. A gate that is a constant is cut out of its region and stays as it is; a cell with several outputs is cut only when all of them are constant, because a splice deletes the whole cell; a region of constant gates only is left as it is, with the warning `SYN0432`, and so is a region with a cell of mixed outputs, with `SYN0433`.
- **Region cover.** The scratch Bit IR is covered for delay and then for area under the arrival at the leaves and the required time at the outputs from the timer view. With `critical` and `map.multi_output` on, the cover also has the groups found on the region (half and full adders): per node it chooses between a cell with two outputs and single-output cells, taking the group for a root only where it arrives no later than the best single cell and does not make the other root later, and under the required times by area. Both outcomes are checked by the region check (simulation of the region before and after the splice).
- **Unchanged and constant regions.** A region whose cover is the cells it has (cells of one sizing family, the same function and pins in any drive, on the same nets) is not spliced and is counted as unchanged, so a region that the sizing made larger is not made again in the next round. A gate that touches a net the timer holds constant (tied, driven by a tie cell, a case analysis or a value propagated from them) is out of every round of the remap (`constant_gates` of the output): the net is never folded, and an edit on it makes the timer build again; the regions grow from the other gates. A region whose cover would drive an output from a constant or reads one is left as it is and counted (`constant_left`). When that leaves a round with no region, the regions are cut four times smaller (`map.region_cost` divided by four, down to 1) and the round is planned again without a commit, so only the parts that read a constant stay as they are; the smaller bound stays for the rest of the command. The constant is the work of logic optimisation.
- **Splice.** One transaction: the region's instances are deleted, the new gates written with the master pins of the writer and the datapath region of the gate they replace, output nets keep their IDs, the nets of the other replaced roots carry new internal signals before new nets are made, new gates and nets continue the module's names `g<k>` and `n<k>`. Every other instance keeps its ID and name.
- **No-op.** A scope without gates changes nothing, keeps the database epoch and says so in the note `SYN0414`.

`map.scope` serves this order: map critical logic for delay, then buffer and size, then remap the non-critical logic for area. The default flow does not run it (see "The default flows map once, for area; the timed map is the scoped remap"). Remapping under required times of only the logic that needs it follows [@mishchenko07b].

### Where the round lives

The scoped round is the region path of the timing remap, in `crates/sc-synth/src/rewrite/`, with the remap as its one generator. It is not the plug-in interface of a window engine that would replace it; `RegionGenerator` is not grown for other generators. `map` stage with `map.scope = critical | noncritical` and the loop of the stage `remap` of `synthesize` both run the round driver (`run_rounds`: a mark per round, the plan and splices of `rewrite_round`, the commit and sync, then the hooks `after_splice`, `judge` and `replan` of the command), so there is one splice, one region check and one loop for both.

- `EngineState` holds what a loop of rounds carries: the gates of each module, the net view and the next names, with a stack of undo records (`push_commit` per spliced round, `pop_commit` takes the newest off, `keep` drops its record). A caller takes gates out of it with `exclude` (the marked cells of `set_dont_touch`, found by `sc-app`, which depends on the optimiser) and `exclude_constants`.
- `RemapGenerator` says where a round starts (`seeds`), how far its regions grow (`halo`, `siblings`), whether a cover that is not smaller is dropped (`shrink_only`) and how a region is covered (`cover_region`). It is the critical remap or the area recovery.
- A round reads `sc_timing::Timing` directly: the slack of each gate (`inst_slack`), the times of a region (`region_times`, on `Timing::boundary`) and the constants of the timer (`is_constant`).
- `Hooks` are the test faults of a round: they exist only in a build with the feature `testing`, are set for one thread and end when their guard drops.
- A round reads the regions in module order, cuts them by `map.region_cost`, reads and times them in waves of four times the thread count (serial, the timer view needs `&mut`), covers each wave in parallel, splices serially in region order and checks each region by simulation before the transaction commits. The netlist, the events and the metrics are the same at any thread count; `tests/it/scoped_round_digest.rs` fixes them by digest at a tight and a relaxed target.

### Step 2: the round loop

The stage `remap` of `synthesize` is step 2 of the synthesis flow, right after the stage `uniquify` and before the design-rule buffering. It is on by default (`opt.remap_timing.enabled`); a leave-one-out run (32 runs on `ibex.minimal`, `cvfpu.fp32_fma` and `serial_link.default`) gave a period 825 ps shorter on `ibex.minimal`, 234 ps shorter on `serial_link.default` and no change on `cvfpu.fp32_fma`. The timer is the step model M1: the fitted delay of each arc at its actual gain with no clamp and the fitted output slew plane at the input slew of the arc (so the slews of a chain follow the slew at its input; evidence: `the_slew_of_a_chain_follows_the_slew_at_its_input` and the gain-mode worst slacks on [Delay calculation](/design/library-and-delay/delay-calculation/)), a net above `timing.gain_target` times the input capacitance of the largest cell of the sizing family of its driver priced as an ideal tree of the smallest buffer [@sutherland99] (below that, sizing can still reach the target, and the net is timed unbuffered at its real gain), no wire, no buffered-net model. A region cover prices an arc with the line of the cell at `timing.gain_target` and the fanout term, so the covers and the timer that judges them read one model; `map.gain`, `map.fanout_term` and `timing.buffered` are fixed by it, in the stage `remap` of `synthesize` and in a scoped `map` alike (`APP1439` for a given value).

A region of a critical round whose cover misses a required time is also covered in its arrival-driven forms, and the cover with the highest worst output slack is spliced: `opt.remap_timing.decompose` is `none` (the form the netlist has), `balance` (also the AND trees built again by the arrivals of their inputs) or `sop` (also SOP balancing [@mishchenko11], which moves a late input up through a chain that alternates AND and OR). The forms, their levels and the rule between them are those of the placed restructuring (see "The forms of a region" on [Restructuring on the placed netlist](/design/frontend-and-synthesis/timing-driven/placed-restructuring/)); the gate delay of a level is read from the step model, and a model with no delay for the reference cell covers the form of the netlist only (`OPT0232`). The area remap after the rounds and the scoped `map` cover one form.

A form is chosen by the times of its own cover, and the timer that judges the round does not always confirm them. A critical round that splices a region in a form is therefore run both ways: it is taken back and run again from the same state with no form, and the round with the higher worst slack on the timer of the step after its sizing stays (`OPT0233`). Two worst slacks within `opt.repair_timing.wns_band_pct` percent of the shortest clock period of each other are a tie: the round with the smaller cell area stays then, and the round without the forms on equal areas. That knob is the band inside which the setup repair reads two worst slacks as the same, so the remap pays no area for a difference that the repair behind it does not tell apart, and one knob states that distance for both steps. The round that stays is then judged against the netlist before it like any round. The tie comes before that judge: a round without the forms that wins a tie by its area and is no better than the netlist before it is taken back and the rounds end, also where the round with the forms, higher by less than the band, would have been kept. When the round without the forms makes no edit, the round with the forms stays. The comparison is of whole rounds: every region of a round takes its best form, or none takes one.

A round that takes no form runs once. A round that is run both ways costs two times the plan, the splices and the sizing of a round when the round without the forms stays, and three times when the round with the forms stays: that round was taken back so that the other could start from the same state, and it is made again. The ways run one after the other, because each writes the one database and the one timer of the loop, whose journal is ordered; two ways at once would need a copy of both. The parallel work inside a way is that of a round, one way is live at a time, so the peak memory is that of a round, and the result is the same at any thread count (`tests/it/remap_contest_threads.rs` of `sc-opt`). The serial part is the count of ways, at most three for each of at most `opt.remap_timing.rounds` rounds, and does not grow with the design.

The default is `sop`. Against a build of main, which has no forms, the median of the worst slack after legalisation is better at every measured point that misses its target, by 4 to 131 ps, and the points that meet their target keep their slack with the same or less cell area (see "Measured, the forms of a region" under Evidence). The limit of the rule is its judge: the timer of the step chooses between the two rounds, and its choice does not always predict the result after placement. On `cv32e40p.default` the forms with no comparison gain 29 ps in the median of the worst slack after legalisation, and the comparison keeps 4 ps of it.

The delay of a net in M1 never falls as its load rises. A driver that is not the largest of its family has two regimes: below the threshold the net is unbuffered at the real gain of that driver, which can be above the target; above it the net is priced as an ideal tree rooted at the largest cell of the family. Without a correction the delay would drop across the threshold, because the tree prices the driver at the target gain, and the area remap and the sizing of fan-in nets could gain from that step, which is an artifact of the model and no property of any cell. Above the threshold the net therefore costs the larger of the tree delay and the unbuffered delay of the current driver at the threshold load (the target times the gain unit of the largest cell), and its output slew is the larger of the stage slew and the slew of that driver at the threshold, so neither the delay nor the slew of a path through the net falls as the load rises; the slew is pessimistic for a large tree. A driver without a family has the threshold at its own gain unit, where the two agree, so it is unchanged. The gain unit is the pin capacitance of the arc's input pin (per arc, not one number per cell); the recovery reads the smallest unit over the arcs of the cell from the timer itself (`Timing::tree_unit_ff`), so the tree regime of the recovery and of the timer have one source. The timer's family is the sizing family without the `synth.dont_use` patterns, which the timer does not know (the Liberty `dont_use` flag and the special cells are out): a cell excluded only by such a pattern can still be the tree root of M1.

A round is one scoped round of the critical remap (the gates within epsilon of the worst slack, `map.scope_halo` levels of fan-in gates, groups on) and the sizing of the cells it touched, two commits with a timer sync after each, judged as one (the output has the worst slack and the area after the remap alone, `after_remap`, and after the sizing): the round is kept only when the worst setup slack is strictly better in fixed point, else it is undone [@singh88]. A round that is undone, and a round that makes no edit, is followed by a round on twice the band, or ends the rounds (see "A round that changes nothing"). Every slack read of the loop is the worst over the scenarios of the timer: the seeds, the figures and the keep rule. The sizing takes, for each cell the round made, the smallest member of its family whose gain on its net is at most `timing.gain_target` [@sutherland99], deepest cells first with the loads updated by each pick: a grown driver raises the input capacitance that its own drivers see, and the pick of a driver counts it. The cells of a region that is left as it is and the drivers of the nets the regions read may only grow, so a path through them is never slowed by a smaller driver; they go in the one reverse topological order with the cells the round made, so a driver sees the size of the cells it drives. The notes of the commits of a round (and of the area remap) are emitted when the round is kept.

After a kept round the sizing gives back the area it spent where there is slack, under the required times [@chen04]. Each cell the round made or sized, in topological order, takes the next smaller drive of its family when
- the cone of that move (the timer's evaluation of the resize, without a commit) keeps every endpoint it reaches met, or no worse than it is when it is not met; the losses of the moves already taken in the pass count against the same endpoints;
- its net is not in the tree regime of the step model (a load above `timing.gain_target` times the input capacitance of the largest cell of its family): there the timer prices an ideal tree with no area, so a smaller drive would save area that the stage `buffer` spends again; below that the slower unbuffered net is judged by the cone like any other move; and
- a cell that only grew (a leaf driver, a cell of a region left as it is) does not go below the master it had before the round.

The moves of a pass are one transaction and one sync. The pass is kept only when the worst slack (at or above the smaller of its value after the round and zero), the total negative slack and the number of violating endpoints are all no worse than after the last kept pass, else it is undone and the recovery ends; the passes go on while one takes a cell down. The sizing picks the smallest drive within the gain target, which the timer times as if it were a tree only above the family maximum, so the recovery finds the cells whose smaller drives still fit the slack. A smaller driver has a slower output slew, and the slew of a gate is the worse of its input slews, so the recovery refuses a smaller driver that raises the merged slew of a critical gate downstream; with the slew plane this is the case in the test `the_recovery_refuses_a_smaller_cell_that_slows_the_critical_path_through_the_merged_slew` (nothing recovered), and with a slow input on the other pin of that gate the merged slew is not changed and the recovery takes the size back (`the_recovery_takes_back_the_size_of_a_cell_that_has_slack`).

The recovery is serial. `Timer::evaluate` takes `&mut Timer`, because it writes the cone into the timer and puts it back, so one timer judges one move at a time (a timer per thread would be a copy of the whole timer state), and the acceptance of a move depends on the slack that the moves accepted before it used. A pass costs the candidates times the cone of a move (at most 100000 vertices) and one sync of its edit; the passes are at most the number of drives of a family. The work scales with the cells a round touches, never with the design.

After the rounds one area remap of the cells the kept rounds made follows [@chen04]. It covers the cells outside the critical band of the slack after the rounds, under the required times of the timer after the last kept round, with the same groups as the critical remap (`map.multi_output`): cells that have two outputs are seeds, and the seed gates that read the same two nets are one region (only among the seeds), so a half or full adder that a delay remap split where the slack is now spare can be put back (its two roots read the same leaves but are no gate to gate pair, and a cover takes a cell with two outputs only when both roots are in its region). A region whose cover is not smaller than its cells is left as it is (the row of the area remap counts `regions_kept` and `regions_skipped`), so a region never grows. The remap is kept when the figures are no worse by the rule of the recovery (the worst slack at or above the smaller of its value and zero, the total negative slack and the number of violating endpoints no worse, so a met design has slack to spend but no met endpoint goes negative) and the cell area is smaller. The rounds are bounded by `opt.remap_timing.rounds`, a cost cap that the measurements below leave at 4. A round that makes no edit is stored in the output (`kept` false) with what the scope found: the regions grown, those that could not be read, those that need a buffer the libraries lack, those left for a constant and those whose cover is not smaller (`OPT0085` gives the same counts). Delay-optimal covering of each region follows [@kukimoto98].

The timer syncs twice per round (after the remap and after the sizing) from the change log of the database; the pin tables are an overlay of the rows of the changed instances and nets, and of the port rows of the nets a port was connected, taken off or deleted on. The sorted gate lists of the loop are patched in place from the instances a round deleted and made, with one undo record (the deleted gates, the made instances and the name counters) that a kept round drops, and the net view takes one layer per round that an undone round drops. So a round costs its edit and the parallel slack read, and the output reports zero rebuilds of the tables and the timer in a loop of rounds. Hold is not read before the clock tree. The gain mode of the timer times the first corner only (`TIM0805`), so a loop of rounds runs on designs whose scenarios are in the first corner.

### A round that changes nothing

**Decision.** A critical round whose regions all keep their cells with nothing to size, or that does not improve the worst slack and is undone, leaves the design as it was. (A round that finds no gate or no region to cover still ends the rounds.) The rounds do not end on it: the next round takes the gates within twice the epsilon of `wns_range` (`OPT0241`). That round counts against `opt.remap_timing.rounds`, is run both ways when it takes a form and is kept or undone like any round. A kept round puts the band back to its width. At most `opt.remap_timing.widen` rounds in a row run on a band doubled once more each; the default is 1, and 0 ends the rounds on a round that changes nothing. The selectors `slack` and `percent_cells` have no band to double, and the knob is not read with them. The rule is in the round driver (`Rounds::widen`, `sc_synth::rewrite`), so the trial of the stage `datapath`, which runs the same rounds, has it too.

**Why.** A round is a function of the design and the band. A round with no edit says that the cover of the gates of the band is the cells they have, and a round with no gain that this cover and its sizing are no better. Neither says that a round on more gates gains nothing: the cover of a region is bounded by its leaves, and a wider band takes the cones beside the worst paths into the region, so the cuts of a critical gate may reach into them. The epsilon is the error of the timer [@singh88], and a round that changes nothing is evidence that this band is too narrow for the state the rounds reached. Whether the rounds stop there or go on depends on which gates the band takes, and that is one of the places where a change of the clock period by 0.5 % changes the netlist: on ASAP7 `ibex.minimal` at 1000 ps, three of the five periods of the measurement below end after two kept rounds on such a round, and two go on to the cap of four, 43 to 98 ps better on the step model.

**Measured.** `cargo xtask bench corpus pnr --kit K --variant V --period-ps P --stop-after legalize_new --timing-steps timing_gp,timing_legal --threads 16`, from RTL, five periods a point (the period and the period plus and minus 0.5 % and 1 %), main (commit 80fb81c257) against the same commit with the rule, the two arms of a period back to back on one host. The worst slack is that after the last phase of the step `timing_legal`, the area that of the cells after it; median and range of the five runs.

| design and kit, target ps | arm | worst slack after legalisation, ps | cell area um2 | flow CPU s | peak memory GiB | remap rounds kept in each run |
|---|---|---|---|---|---|---|
| cv32e40p.default ASAP7, 1000 | main | -228.8 (-240.0 to -148.5) | 2632.3 | 494 | 4.1 | 1, 1, 1, 4, 1 |
| | rule | -228.8 (-240.0 to -148.5) | 2652.7 | 559 | 3.8 | 2, 1, 1, 4, 3 |
| ibex.minimal ASAP7, 700 | main | -739.1 (-767.1 to -574.4) | 1822.7 | 890 | 4.3 | 2, 2, 3, 2, 2 |
| | rule | -739.1 (-767.1 to -574.4) | 1822.7 | 880 | 4.3 | 2, 2, 3, 2, 2 |
| ibex.minimal ASAP7, 1000 | main | -331.4 (-384.4 to -283.4) | 1838.3 | 1152 | 4.3 | 4, 4, 2, 2, 2 |
| | rule | -234.9 (-308.2 to -216.8) | 1956.7 | 1255 | 5.4 | 4, 4, 3, 3, 3 |
| ibex.minimal ASAP7, 1600 | main | met in 5 of 5 | 1710.6 | 445 | 0.7 | 3, 3, 2, 4, 3 |
| | rule | met in 5 of 5 | 1710.6 | 447 | 0.8 | 3, 3, 2, 4, 3 |
| ibex.minimal sky130, 8000 | main | -16.6 (-145.9 to 0.0) | 119972.6 | 1442 | 7.1 | 4, 4, 4, 3, 4 |
| | rule | -16.6 (-145.9 to 0.0) | 119972.6 | 1518 | 7.2 | 4, 4, 4, 3, 4 |
| ibex.minimal sky130, 13000 | main | met in 5 of 5 | 102559.6 | 124 | 0.5 | 0, 0, 0, 0, 0 |
| | rule | met in 5 of 5 | 102559.6 | 123 | 0.5 | 0, 0, 0, 0, 0 |

The runs are in the order of the periods, shortest first. `synth.check` proves every output in every run, with none unproved and none different. The hosts were shared, at load averages of 10 to 37, so the CPU times are those of one run of each arm on one host and no more exact than that.

- **Where it acts.** On `ibex.minimal` ASAP7 at 1000 ps the three runs whose rounds ended after two kept rounds keep a third on twice the band and end 115 to 150 ps better after legalisation, for 6.5 to 7.8 % more cell area; the two runs that reach the cap are the same netlists. The median is above the best run of main.
- **Where it does not.** On `ibex.minimal` ASAP7 at 700 ps the wider round gains nothing in any of the five runs, and the slacks and areas are those of main; the range of 193 ps there has other sources (the trial of the stage `datapath` picks another adder at one period, and the rounds of the placed restructuring keep 0 to 4 rounds). On `cv32e40p.default` two of the five runs keep a wider round, one ends 10.7 ps better and one 3.9 ps worse after legalisation, inside the range of main.
- **Met points and sky130.** At the two points that meet their target, and on `ibex.minimal` sky130 at 8000 ps, whose rounds end at the cap or on a met slack, the worst slack and the cell area after synthesis and after legalisation are the same in every pair.
- **Cost.** A wider round counts against the cap, so the stage `remap` runs at most `opt.remap_timing.rounds` rounds, and one or two more than before where the rounds ended early. A wider round whose band takes no new gate is made again as it was; it is not skipped. The flow takes 9 % more CPU time in the median on `ibex.minimal` at 1000 ps and 13 % on `cv32e40p.default`, and the peak memory of the run at 1000 ps is 5.4 GiB against 4.3 GiB.
- **Not measured.** `opt.remap_timing.widen` above 1 on the six points (2 gives the slacks and areas of 1 on `ibex.minimal` ASAP7 at 1000 ps), and the rule with a cap above 4.

**What would change it.** A point of the measurement where the median with the rule is worse than the range of main, or a met design that grows: the default goes back to 0. A judge of a round that reads more than the worst slack (the total negative slack inside the band) may keep rounds that end the loop today and take the place of the wider round.

### Cells with two outputs inside the critical range

**Decision.** A cell with two outputs (a full or half adder [@tempia23]) saves area. When the library has one drive of it, no step after the cover can size it, and it is slow for a late signal: both outputs come from one cell and the sum arc is slower than an XOR cell. With `map.multi_output_critical` a round leaves no cell with two outputs and one drive inside its critical range. The switch is on by default.

A cell has one drive when no other usable cell with several outputs can stand for it by the rule of the sizing families: the same pins, the same functions and the same sequential behaviour. Another drive and another threshold both count as a second cell. A cell whose family has a second cell is not touched by the rule: the setup repair can put the other cell in its place (a size step or a threshold swap), and the delay pass takes it where it arrives first, as with the switch off. A library in which every such cell has a second drive has no rule, and its covers are the covers with the switch off.

The range is `map.critical_range` times the delay of the worst path above the worst slack, halved near the target by `map.critical_narrow` (see "The band and the clock period"). It is computed from the timer of the round, so it has no value per kit. Three rules use it:

- A cell of the rule whose slack is below zero and within the range of the worst slack is a seed of the round, beside the gates the selector picks.
- The delay pass of a cover takes no cell of the rule.
- A pass under required times takes one only at a root whose output arrives at least the width of the range before the required time the pass holds for it. A root with no required time has no range. A root that no cell with one output implements takes the cell in any case.

The stage `remap`, the scoped `map` and the placed restructuring read the same rule. In the stage `remap` and the scoped `map` the range is the band of the round. In the placed restructuring it is wider than the band of that phase, which is a share of the clock period (`opt.restructure.band_pct`). A round with a worst slack at or above zero has no range, so a design that meets its timing keeps its adder cells. `map.multi_output = off` takes every such cell out of the design; this rule takes out those of one drive near the worst paths of some round.

**Why the seed rule.** An adder cell made by an earlier round or by the area cover stays where no later round covers its region again. In the stage `remap` with the selector `wns_range` the range is the band of the selector, so every cell in the range is picked already and the seeds add nothing. The placed restructuring has a narrow band: its seeds are what brings an adder cell near the worst path into a round, and its pass case is the one that shows the seed rule alone. Without the seed rule the two cover rules change little: on the fixed cut of `ibex.minimal` at 700 ps (ASAP7) the placed result is 1199 ps against 1186 ps, and with the seed rule 1152 ps.

**Why one drive.** The reason of the rule is that no step after the cover can change the cell. Where the family has a second cell that reason does not hold, and the delay pass already compares the arrival of the cell with the arrival of the cells of one output. ASAP7 has one drive of its full adder and of its half adder. sky130 has three drives of each, and one drive of its three other adder cells.

**Evidence.** Flow from RTL to legalisation, the rule on against off from one binary, five periods per point (the target, plus and minus 0.5 % and 1 %). Achieved period in ps; a pair is on minus off at one period.

| Point | Off, median | On, median | Pairs | Median pair | Met, off / on | Cell area | Two-output cells after `remap`, off / on |
|---|---|---|---|---|---|---|---|
| `ibex.minimal`, ASAP7, 700 ps | 1152.2 | 1127.7 | +10.9, -54.4, -4.7, -51.4, -6.0 | -6.0 | 0 / 0 | +2.2 % | 212 / 245 |
| `ibex.minimal`, ASAP7, 1000 ps | 1205.9 | 1150.8 | +158.1, -86.6, -46.3, -136.8, +10.4 | -46.3 | 0 / 0 | +1.6 % | 277 / 193 |
| `cv32e40p.default`, ASAP7, 1000 ps | 1060.8 | 1038.8 | -33.6, -73.6, -47.1, -0.4, -2.7 | -33.6 | 0 / 0 | +3.7 % | 720 / 698 |
| `ibex.minimal`, ASAP7, 1400 ps | 1400.0 | 1400.0 | 0, 0, 0, 0, 0 | 0 | 5 / 5 | -2.3 % | 230 / 201 |
| `cv32e40p.default`, ASAP7, 1300 ps | 1300.0 | 1300.0 | 0, 0, 0, 0, 0 | 0 | 5 / 5 | -0.3 % | 749 / 719 |
| `ibex.minimal`, sky130, 8000 ps | 8038.1 | 8038.1 | 0, 0, 0, 0, 0 | 0 | 4 / 4 | 0.0 % | 418 / 418 |
| `ibex.minimal`, sky130, 10000 ps | 10000.0 | 10000.0 | 0, 0, 0, 0, 0 | 0 | 5 / 5 | 0.0 % | 491 / 491 |

On sky130 the runs with the rule are the runs without it: the same achieved period and the same cell area at every period.

Every run is proved equivalent by `synth.check` with no output left open. The rule costs wall time where it acts: the median of the flow is 638 s with the rule against 384 s without it at `ibex.minimal` 700 ps, 489 s against 401 s at 1000 ps and 608 s against 503 s at `cv32e40p.default` 1000 ps. The pair at exactly 1000 ps of `ibex.minimal` is 158 ps slower with the rule; the other four periods of that point are faster or within 11 ps.

On the fixed cut of `ibex.minimal` through the placed steps (one run per point, a noise of 30 to 50 ps), achieved ps and cell area in um2:

| Target | Off | On | `map.multi_output = off` |
|---|---|---|---|
| 700 ps | 1186 (1044) | 1152 (1045) | 1073 (1077) |
| 707 ps | 1252 (1026) | 1050 (1094) | 1083 (1067) |
| 1000 ps | 1117 (989) | 1057 (1086) | 1102 (1076) |
| 1010 ps | 1097 (1030) | 1105 (1054) | 1096 (1065) |

The rule gains what turning the cells off gains, and its area is not lower than that on this cut: most adder cells of this design come within the range of some round. The placed restructuring ends with 31 to 91 of 287 adder cells.

Two variants lose. A wider range (0.1 to 1 times the delay of the worst path) costs 5 to 12 % of the cell area on the cut for no further gain. Covering a region that grew from adder cells alone with cells of one output, held to the arrivals it has, ends at 1084 to 1159 ps on the 700 ps cut with more area.

**What would change it.** The switch goes off when a point of the corpus is slower in the median pair with it or a met point is lost. A measurement on a kit with several drives of its adder cells in which those cells are still the slow stage of the worst paths would extend the rule to them. An area recovery that puts an adder cell back where the slack is spare after the last round would lower the area cost.

### Shared modules

The stage `uniquify` runs before the remap, so each instance of a block has a module and a region of its own there.

### Boundaries

The timer reads the hierarchy flat. A port of a non-top module gets the arrival or required time of its pin in the flat view, so module boundaries are fixed budgets. Datapath regions are cut points too (see [Logic and datapath by slack](/design/frontend-and-synthesis/timing-driven/logic-and-datapath/)).

### Register builds

Register mapping chooses a build by area and timing. With a delay objective it uses the arrival of each build's data cone from the same model and the timer view's required time at the register's data pin (the period minus setup when no entry exists); the rule "smallest area within one level of the fastest" stays, with one level = `D_norm`. Under the area objective the build choice uses "cut depth times one level", so an area map is unchanged bit for bit.

### K covers per node

Each node and phase keeps up to K non-dominated (arrival, area flow) candidates (`map.covers`, default 1). The list is truncated by arrival spacing, as the area-delay curves of [@chaudhary95] are. A candidate's point for a target arrival takes per leaf the cheapest point that arrives in time. The required-time passes choose among the K. About 64 bytes per extra cover per node and phase.

### Self-check

The read-back runs on every module whose netlist or Bit IR changed since its last passing read-back. A stamp per netlist module (a hash of its instances, masters and connections, and a hash of its Bit IR module) is stored when the read-back passes; a module whose hashes equal the stamp is not checked again. A scoped map reads each region back from the netlist after its splice and compares it with the region before it by simulation on random patterns, before the commit (`SYN0429`). The verdict stays external: the equivalence oracle and OpenSTA.

### Scale

One task per module, results in module order. Pass D, the backward pass and recovery are serial inside a module. Per node the mapper adds about 60 bytes at K = 1: node arrival, load and wire delay while the cuts are enumerated (24), arrival and required time per phase in the cover (32), the root `C_in` (4). The cut arrival sits in the padding of the 48-byte cut.

### Epsilon of the critical band

The measurements of this section were made with a band of 0.1 times the magnitude of the worst slack. At 0.5 to 0.6 times the design period the remap used to stop at once (`OPT0085`) and hand back the area map: the critical band is then wide, the regions of the band join into one (505 gates on `ibex.minimal` at 6.5 ns), and the cover of such a region tied a pin of a cell to a constant (an `o2bb2ai` with one pin at 0, an `a21o` with one pin at 1; found by printing the cover of the 505-gate region), which the splice leaves to the tie insertion, so the whole region was left. The remap now takes the gates that touch a constant net of the timer out of the plan and cuts the regions smaller when a cover reads a constant (see "Unchanged and constant regions"). Measured at commit `9c5bd9ee44` with the period sweep of the synthesis comparison (sky130, OpenSTA with no wire as the judge, achieved period in ns and area in um2; load average 50 to 200 on a shared box, so no time is compared; the control is the tree before the change):

| Design | Target ns | Control | Now |
|---|---|---|---|
| `ibex.minimal` | 6.5 | 11.642 at 111242 | 10.036 at 118604 |
| | 8.45 | 8.890 at 115825 | 8.890 at 115825 |
| | 10.4 | 9.654 at 112314 | 9.654 at 112314 |
| `cv32e40p.default` | 7.0 | 11.368 at 160350 | 8.600 at 172355 |
| | 8.4 | 11.368 at 160350 | 8.124 at 169595 |
| | 11.2 | 9.981 at 161008 | 9.783 at 161004 |
| `serial_link.default` | 2.88, 3.84, 4.8 | 3.217, 3.559, 4.419 | the same |
| `cvfpu.fp32_fma` | 16.8 | 25.942 at 33161 | 18.235 at 54732 |
| | 21.0 | 19.941 at 39736 | 19.700 at 39782 |

The error of the model M1 against the judge, as the longest path after the buffer trees and sizing minus the longest path of M1 at the end of the rounds (target minus worst slack), is 0.23 ns optimistic on `ibex.minimal` at 8.45 ns and 0.24 to 1.07 ns pessimistic at the other points (shares of the M1 path: +2.6 % to -8.4 %). The error is a bias that follows the length of the path, not one distance. The epsilon of the method is the error of the timer [@singh88], so a band of the largest error (1070 ps, tried as the measured error of the step model) was measured against `map.critical_range` 0.1:

| Design | Target ns | 0.1 times the worst slack | 1070 ps |
|---|---|---|---|
| `ibex.minimal` | 6.5 | 10.036 at 118604 | 7.995 at 130594 |
| | 8.45 | 8.890 at 115825 | 8.076 at 125819 |
| | 10.4 | 9.654 at 112314 | 9.714 at 115762 |
| `cv32e40p.default` | 8.4 | 8.124 at 169595 | 8.232 at 187814 |
| | 11.2 | 9.783 at 161004 | 10.367 at 164799 |
| `serial_link.default` | 2.88 | 3.217 at 102765 | 3.277 at 103320 |
| | 3.84 | 3.559 at 102178 | 3.812 at 103238 |
| `cvfpu.fp32_fma` | 16.8 | 18.235 at 54732 | 21.829 at 45773 |
| | 21.0 | 19.700 at 39782 | 18.273 at 58416 |

The fixed band takes a design of a short period into one region (it is a fifth of the design period of `serial_link.default`), covers more than the slack asks for and loses period and area on `cv32e40p.default` and `serial_link.default` at every point; it wins period on `ibex.minimal` at the cost of 10 to 12 thousand um2. It is not used. The error follows the length of the path, so the epsilon is a share of the path: `map.critical_range` times the delay of the worst path, with the note `SYN0465`.

### The band and the clock period

**Decision.** The epsilon of `wns_range` is `map.critical_range` (0.03) times the delay of the worst path, halved once for each halving of the worst slack below `map.critical_narrow` (0.1) times that delay (`sc_synth::critical_band_ps`). The delay of the worst path is its arrival at the endpoint less the arrival at its first pin (`sc_timing::TimingReady::worst_path_delay`, one walk of one path a round). One rule serves the rounds of the stage `remap`, the trial of the stage `datapath`, which runs the same rounds, and the root bound of the trees of `opt.buffer.timing_trees`.

**Why.** A band that is a share of the worst slack moves with the clock period, because the worst slack does: one ps of period moves the edge of a band of 0.1 times the worst slack by 0.1 ps, and a gate enters or leaves the critical set. A round is not continuous in its gates: the cover of the region and the sizing after it give another netlist, and the next round starts from it. Measured on ASAP7 `ibex.minimal` with that band (`bench corpus pnr`, 16 threads; the need is the clock period minus the worst slack of M1):

- At 1000 ps round 2 takes 327 gates, at 999 ps 328 (the band is 70.9 and 71.0 ps). Round 3 then ends at a need of 1671 ps at 1000 ps and is undone, and at 1604 ps at 999 ps and is kept, for 4.7 % more cell area; after placement and repair the run at 999 ps is 20 ps slower.
- At 1200 ps the first difference is one stage earlier: the trial of the stage `datapath` runs the same rounds, keeps three of them at 1198 ps and one at 1199 ps, and gives the adder of the ALU another architecture. The run at 1198 ps ends 101 ps slower after placement and repair.
- The flow is deterministic: the same period twice, and 1 and 16 threads, give the same netlist.

The delay of a path does not move when every required time moves by one amount, so a band that is a share of it takes the same gates at every period at which the same paths fail. The rule does not make a round continuous; it gives the round the same input.

**Narrowing near the target.** A band of a fixed share of the path keeps taking as many gates when the worst slack is nearly met, where a band of a share of the worst slack shrank. On ASAP7 `ibex.minimal` at 1600 ps, which every variant meets after placement, the fixed share ends with 4.5 % more cell area after synthesis (1832 against 1752 um2); with the narrowing at 0.1, 0.15 and 0.2 of the path delay it ends at 1755, 1757 and 1749 um2. The band is halved in steps so that it is the same between two steps: a period that moves the worst slack at the start of a round across a step (0.1, 0.05, 0.025 ... of the delay of the worst path) changes the band of that round by a factor of two, and that is the one place where the period still moves the edge. Sky130 `ibex.minimal` at 8000 ps, which does not meet its period, ends at 8463 ps (8400 to 8578 over five periods) with the first step at 0.2 of the path delay and at 8271 ps with it at 0.1, so the narrowing starts at 0.1.

**Values.** Single runs on ASAP7 `ibex.minimal` at 1000 ps with no narrowing: the achieved period after placement and repair in ps and the cell area after synthesis in um2 (the band of 0.1 times the worst slack: 1438 at 1757, the medians of five periods).

| `map.critical_range` | Rounds kept | Achieved period | Area |
|---|---|---|---|
| 0.02 (round cap 12) | 5 | 1402 | 1777 |
| 0.025 | 4 | 1424 | 1808 |
| 0.03 | 4 | 1365 | 1815 |
| 0.04 | 4 | 1410 | 1795 |
| 0.05 | 1 | 1510 | 1720 |

At 0.05 the first round takes 1074 gates and every later round loses, also with half and a quarter of the band; halving the band after a round with no gain was measured at 0.05, 0.06 and 0.08 and gains nothing (1510, 1448 and 1466 ps). With 0.03 and 0.04 round 5 loses, so the cap `opt.remap_timing.rounds` stays 4. On ASAP7 `cv32e40p.default` at 1000 ps 0.02, 0.03 and 0.04 give 1329, 1309 and 1320 ps (0.1 times the worst slack: 1334), on sky130 `ibex.minimal` at 8000 ps 8018, 8250 and 8264 ps (8239).

**Measured.** Five runs a point: the period, plus and minus 1 ps and plus and minus 2 ps. `bench corpus pnr --stop-after legalize_new --timing-steps timing_gp,timing_legal`, 16 threads, on shared hosts at a load average of 5 to 70, so no time is compared. Median and range of the achieved period after placement and repair in ps and of the cell area after synthesis in um2; "before" is the band of 0.1 times the worst slack.

| Kit | Design | Period | Achieved period before | after | Area before | after |
|---|---|---|---|---|---|---|
| asap7 | `ibex.minimal` | 1600 | 1600 (1598 to 1602) | 1600 (1598 to 1602) | 1752 (1752 to 1760) | 1756 (1755 to 1780) |
| asap7 | `ibex.minimal` | 1300 | 1400 (1388 to 1414) | 1393 (1383 to 1407) | 1782 (1768 to 1782) | 1774 (1774 to 1774) |
| asap7 | `ibex.minimal` | 1200 | 1408 (1394 to 1510) | 1356 (1350 to 1366) | 1726 (1718 to 1726) | 1848 (1848 to 1848) |
| asap7 | `ibex.minimal` | 1000 | 1438 (1427 to 1456) | 1385 (1365 to 1390) (n = 4) | 1757 (1757 to 1839) | 1815 (1815 to 1815) |
| asap7 | `ibex.minimal` | 700 | 1466 (1463 to 1487) | 1406 (1400 to 1413) | 1851 (1833 to 1851) | 1781 (1781 to 1781) |
| asap7 | `cv32e40p.default` | 1000 | 1334 (1321 to 1386) | 1311 (1307 to 1320) | 2641 (2636 to 2733) | 2541 (2541 to 2541) |
| sky130 | `ibex.minimal` | 13000 | 13000 (12998 to 13002) | 13000 (12998 to 13002) | 104268 (104268 to 104268) | 104268 (104268 to 104268) |
| sky130 | `ibex.minimal` | 8000 | 8239 (8157 to 8285) | 8271 (8114 to 8319) | 110552 (110552 to 110552) | 112259 (112259 to 112259) |
| sky130 | `cv32e40p.default` | 14000 | 14000 (13998 to 14002) | 14000 (13998 to 14002) | 148273 (148273 to 148273) | 148273 (148273 to 148273) |

The five runs of a point that the design does not meet share one netlist after synthesis (two at ASAP7 `ibex.minimal` 1300 ps, 0.1 um2 apart); with the band of 0.1 times the worst slack they have up to four. What is left of the range of the period is the placed flow on one netlist: the timing-driven placement and the repair read slacks that moved by the 1 or 2 ps. At 1600 ps, which the design meets, the runs still split in two (the stage `datapath` chooses by the sign of a slack, and the area recovery keeps the endpoints that are met), 1.4 % of area apart. The sky130 designs at 13000 and 14000 ps meet their period under M1 and are not remapped. Over the periods that ASAP7 `ibex.minimal` does not meet, from 1300 down to 700 ps, the median of the achieved period is 1393, 1356, 1385 and 1406 ps; with the band of 0.1 times the worst slack it is 1400, 1408, 1438 and 1466 ps, slower with every tighter period. The cell area after synthesis is 3.8 % smaller to 7.1 % larger a point; the largest growth, at ASAP7 `ibex.minimal` 1200 ps, comes with a period 52 ps shorter. Sky130 `ibex.minimal` at 8000 ps is 32 ps slower at 1.5 % more area, inside the range of its five runs.

**What would change it.** A measured relative error of the model M1 against the judge takes the place of `map.critical_range` (the epsilon of the method is the error of the timer [@singh88]). A round whose result is continuous in its gates, or a judge that keeps the best of several bands by the timer of the placed design, would allow a band that follows the worst slack again. A design that loses period to the narrowing at a period it does not meet sets `map.critical_narrow` lower. The placed result of two netlists of nearly the same worst slack and area after synthesis differs by more than the range of one netlist at five periods: on sky130 `ibex.minimal` at 8000 ps single runs give 8145 to 8461 ps over the bands 0.09 to 0.11 times the worst slack, and 8190 to 8463 ps over `map.critical_range` 0.028 to 0.032 with the narrowing at 0.2. So the median of one point does not rank two values of a knob; the values above are read over the points together.

### Rounds

The cap `opt.remap_timing.rounds` of 4 stops rounds that M1 still counts as gains (`ibex.minimal` at 8.45 ns ends at -214 ps, `serial_link.default` at 2.88 ns at -582 ps). With the cap at 16 (and a band of 0.1 times the worst slack): `ibex.minimal` at 6.5 and 8.45 ns keeps 4 rounds and round 5 is worse (-3393 and -300 ps against -3122 and -214 ps) and undone (`OPT0080`), the judged period and area are the same as with the cap at 4; `cv32e40p.default` at 8.4 ns keeps 4 and round 5 is undone, the same result; `serial_link.default` at 2.88 ns keeps 5 rounds (M1 -429 ps) and the judged period is worse, 3.262 against 3.217 ns, at 103024 against 102765 um2. A rule that stops when a round gains little of the slack it leaves (tried as `min_gain`) would stop none of these: the rounds that end the loop do so by not gaining at all. The cap stays a work bound and no share is added.

### Knobs

| Knob | Default | Source |
|---|---|---|
| `map.gain` | 4 | fanout-of-4 [@sutherland99]; measured |
| `map.fanout_term` | on | [@sutherland99; @rezvani03] |
| `map.cell_gain` | `target` | [@sutherland99]; measured on a carry chain |
| `map.library_view` | every usable cell | |
| `map.scope` | `all` | |
| `map.critical` | `wns_range` | [@singh88]; measured |
| `map.critical_slack` | 0 ps | owner decision; X5 measures |
| `map.critical_range` | 0.03 | measured; the epsilon as a share of the delay of the worst path (see "The band and the clock period"); a band of the measured error of M1 loses (see "Epsilon of the critical band") |
| `map.critical_narrow` | 0.1 | measured; the worst slack, as a share of the delay of the worst path, below which the band is halved (see "The band and the clock period") |
| `map.critical_percent` | 10 | proposed; X5 measures |
| `map.scope_halo` | 1 | [@singh88]; measured |
| `map.region_cost` | 20000 | proposed; first runs in "Scope and splice" |
| `map.covers` | 1 | [@chaudhary95]; measured |
| `map.weights` | measured | [@kudva02] |
| `map.tie_tolerance` | 0 fs | |
| `map.relax` | `slack` | measured; "Relaxing the outputs a cover cannot meet" |
| `map.multi_output_critical` | on | measured; "Cells with two outputs inside the critical range" |
| `opt.remap_timing.decompose` | `sop` | [@mishchenko11]; measured |
| `opt.remap_timing.widen` | 1 | measured (see "A round that changes nothing"); the band as the error of the timer [@singh88] |

## Evidence

- The pass order (delay-optimal cover, required times, area recovery under them) is published for cut-based mapping [@mishchenko07; @mishchenko07b; @chen04] and is the structure the mapper already has: one switch of the ranking and a feasibility filter.
- Delay-optimal covering of a DAG under a load-independent model is optimal under that model [@kukimoto98].
- Gain-based mapping with discrete cell sizes [@hu03] shows the load-independent model holds when sizing follows. On sky130 hd (tt corner), at the fanout-of-4 slew and gains 0.5 to 4.25, the median absolute delay error against NLDM is 2.1 ps for the own-cell plane, 7.9 ps for a family line by least squares and 8.7 ps for the family mean (families grouped by function, pins and cell family stem).
- Integer femtoseconds: `f64` subtraction does not invert addition, so a required time computed from an arrival may reject its own incumbent. 1 fs is far below any library resolution, and `i64` femtoseconds cover 9200 s.
- One load model: corpus FIFOs have one select driving 260 to 2488 loads, and ibex-small's unbuffered area netlist has slews up to 8.8 ns. A single model keeps "outputs stay met" an invariant instead of a recheck.
- Area slot: cut enumeration takes 86 % of map CPU on ibex-small (sky130 hd), so a second enumeration per ranking is too costly; with arrival ranking alone the recovery passes at loose constraints have no area-best cut to choose, and the loose-constraint area gate is at risk.
- Gate-slack selection: an endpoint's fan-in cone takes every side input of its logic, often most of a module; the epsilon network [@singh88] takes only the gates near the worst slack.
- Read-back: 384 of 442 CPU s of `map` stage on `snitch_cluster.minimal` (sky130 hd) is the read-back, 300 s of it in one 459 k-node module, and the timing flow maps two or three times.
- Area-delay curves per node [@chaudhary95] keep choices that a single cover per node loses; K = 1 is the special case.
- X2, X4, X8 on ibex-small, measured at commit `12fe8c10a6f` (sky130 hd tt, no wires, `uniquify` stage before the delay map, SDC period P with input and output delay 0.2 P; area in um2, WNS of our timer in `gain` mode). At P = 17.5 ns, the design period, every required time is met and the delay map gives the area cover bit for bit (126136; WNS +3.25 ns). Area-only cover against `delay` at `map.gain` 4: 12 ns 126136 and -1.14 ns against 133612 and +1.27 ns; 10 ns -2.97 ns against 146252 and -0.45 ns; 8 ns -4.97 ns against 153029 and -2.33 ns; 6 ns -6.97 ns against 155900 and -3.98 ns. Gains 3, 5, 6 at 8 ns: 153858 and -2.12 ns, 154238 and -2.13 ns, 154514 and -2.25 ns. The table regime (`nldm`) at 8 ns: 151425 and -2.69 ns, 2997 relaxed outputs (2413 in `gain` mode); at 17.5 ns 145698 with 2689 relaxed. Without the fanout term at 8 ns: 146502 and -1.71 ns.
- X4 on ibex-small, measured at commit `107f9dcd196` (same setup as X1: arrival ranking with the area slot, `map.gain` 4, one thread; the SDC has `set_load 0.01` (10 fF) on every output; area in um2 and gain-mode WNS), fanout term with pin capacitances, without the fanout term, and with cut points at `C_ref` (the X1 slot column): 17.5 ns 126354 and +3.32 ns, 126309 and +2.96 ns, 126352 and +3.32 ns; 12 ns 133946 and +1.19 ns, 130844 and +1.25 ns, 133429 and +1.46 ns; 10 ns 145571 and +0.12 ns, 140078 and -0.03 ns, 145023 and +0.02 ns; 8 ns 152271 and -1.56 ns, 146265 and -2.08 ns, 151856 and -1.66 ns; 6 ns 154531 and -3.53 ns, 148128 and -4.16 ns, 154192 and -3.72 ns.
- X1 on ibex-small, measured at commit `445d8bbc365` (same setup as X2, `map.gain` 4, one thread; area in um2 and gain-mode WNS). At 17.5 ns: area-ranked cuts 126136 and +3.25 ns (the area cover), arrival only 127064 and +2.80 ns, arrival with the area slot 126352 and +3.32 ns, ranking per node by the first netlist's slack 126136 and +3.25 ns. At 12 ns: 133612 and +1.27 ns, 134273 and +1.32 ns, 133429 and +1.46 ns, 133350 and +1.40 ns. At 10 ns: 146252 and -0.45 ns, 145746 and +0.02 ns, 145023 and +0.02 ns, 145158 and +0.01 ns. At 8 ns: 153029 and -2.33 ns, 152794 and -1.66 ns, 151856 and -1.66 ns, 151888 and -1.66 ns. At 6 ns: 155900 and -3.98 ns, 155138 and -3.72 ns, 154192 and -3.72 ns, 154220 and -3.73 ns.
- Tests: hand-made circuits where pass D must differ from the area cover (a chain against a balanced tree; a high-fanout node with and without the fanout term), with arrivals computed by hand from the lines; an independent forward walk over the emitted gates gives the same arrivals in femtoseconds; after recovery no node's arrival exceeds its required time except relaxed outputs, and dropping the feasibility filter makes a test fail; at infinite required time the delay-ranked recovery equals the area-ranked recovery where the rankings agree; scope `critical` with nothing selected leaves the netlist unchanged; copies of a shared module stay structurally identical after a splice.

**Measured, the forms of a region.** `cargo xtask bench corpus pnr --kit K --variant V --period-ps P --stop-after legalize_new --timing-steps timing_gp,timing_legal --threads 16`, from RTL, on six points of `ibex.minimal` and `cv32e40p.default` on ASAP7 and sky130. Each point runs five times, at the period and the period plus and minus 0.5 % and 1 %, inputs that should change the result little. The two arms are builds on the commit 6741c46a4 of main: main, which covers the form of the netlist only, and the default, with `opt.remap_timing.decompose` at `sop`, the comparison of the two rounds with its tie band, and `opt.restructure.sop` on. Both arms of a point ran in one job on one host, four runs at a time with 16 threads each, main first. The host was loaded by other jobs (a load average of about 90 to 115), so the times below are rough. The worst slack is the worst setup slack of our timer after the last phase of the step `timing_legal`, and the cell area is read there. The figures are the median of the five runs, with the range of the slack in brackets; the pairs are the default less main at the same period, periods in rising order.

| design and kit, target ps | worst slack ps: main | default | pairs ps | cell area um2: main | default |
|---|---|---|---|---|---|
| cv32e40p.default ASAP7, 1000 | -231.1 (29.1) | -227.3 (93.5) | +9.2, +3.8, +1.6, +72.5, -0.6 | 2751.6 | 2633.0 |
| ibex.minimal ASAP7, 700 | -700.6 (35.2) | -570.0 (57.9) | +117.3, +151.0, +110.5, +155.6, +160.2 | 1912.7 | 1930.2 |
| ibex.minimal ASAP7, 1000 | -364.5 (71.4) | -308.4 (93.5) | +113.0, +115.5, -47.8, -22.0, +53.5 | 1995.9 | 1963.3 |
| ibex.minimal ASAP7, 1600 | 0.0 (0.6) | 0.1 (0.3) | -0.3, +0.1, -0.1, 0.0, +0.1 | 1807.3 | 1719.8 |
| ibex.minimal sky130, 8000 | -9.0 (33.8) | 0.2 (13.6) | +20.8, +9.2, +3.0, +25.2, 0.0 | 118476.1 | 120038.9 |
| ibex.minimal sky130, 13000 | 30.0 (76.3) | 30.0 (76.3) | 0.0, 0.0, 0.0, 0.0, 0.0 | 103556.8 | 103556.8 |

- **Missed points.** The median is better with the default at each of the four points that miss their target: by 3.8, 130.6, 56.1 and 9.2 ps, and the median run of ibex.minimal on sky130 at 8000 ps meets its target. Three of the twenty pairs are worse: one by 0.6 ps, and two at ibex.minimal ASAP7 at 1000 ps, by 47.8 and 22.0 ps, both less than the 71.4 ps by which the runs of main differ there.
- **Met points.** ibex.minimal ASAP7 at 1600 ps stays met in every run, with 4.8 % less cell area in the median. At ibex.minimal sky130 at 13000 ps the slack and the area of the two arms are the same to the last digit in all five runs.
- **Area.** The medians of the default differ from those of main by -4.3, +0.9, -1.6, -4.8, +1.3 and 0 % in the order of the table.
- **Cost.** The CPU time of the flow is 0.85 to 1.29 times that of main in the medians of the points, and the peak memory of the run 0.75 to 1.61 times, on the loaded host. Both follow the work of the placed steps on another netlist more than the remap (see "Measured, threads and the cost of the comparison").
- **The forms with no comparison.** A build of the same commit that takes every form the covers choose, with no second round, was run on two points against main in a job of its own: cv32e40p.default ASAP7 at 1000 ps has a median of -201.8 ps against -231.1 ps (pairs +89.3, +11.9, +40.8, +68.8, -0.6 ps) and ibex.minimal ASAP7 at 700 ps -611.9 ps against -700.6 ps (pairs +70.9, +87.7, +115.9, +100.7, +73.8 ps). The comparison keeps 3.8 of 29.3 ps on the first and gains 130.6 against 88.7 ps on the second. On cv32e40p.default the five runs with the comparison are the same with and without the tie band, so what is given up there is the choice of the timer of the step between the two rounds.
- **Not measured.** The value `balance` alone on these points, and how often a round is run two and three times.

**Measured, the comparison on a small unit.** The comparison is decided on the unit of the guide chapter on placement: a 12 by 12 multiplier with a 28-bit accumulator, about 700 cells of the sky130 HD library of the example kit, with the RTL and the constraints of the guide page "Global placement". It is arithmetic for the most part, and the levels of a form count AND gates and take an XOR as a leaf, so the times of a cover say little about its delays. The flow is that of the guide: `synthesize -buffering logical`, a floorplan at a utilisation of 0.5, `place.global`, `floorplan.place_pins`, `place.global`, `place.legalize`, `place.detailed`, the worst setup slack of the timer with Steiner wires, then `optimize -phases setup -legalize_changed true` and the worst slack again. One build, the default on the commit 6741c46a4 of main, runs the clock periods 3.90 to 4.60 ns with `opt.remap_timing.decompose` at `none`, `balance` and `sop`; a run is deterministic, so each point is one run. The first three columns are the worst slack of the step model after the stage `remap`.

| period ns | step model ps: `none` | `balance` | `sop` | placed ps: `none` | `balance` | `sop` | after the setup repair ps: `none` | `balance` | `sop` |
|---|---|---|---|---|---|---|---|---|---|
| 3.90 | -127 | -77 | -119 | -911 | -972 | -892 | -314 | -259 | -342 |
| 3.95 | -64 | -64 | -64 | -871 | -856 | -856 | -240 | -245 | -245 |
| 4.00 | -234 | -234 | -234 | -1033 | -1033 | -1033 | -493 | -493 | -493 |
| 4.05 | 10 | -26 | -12 | -838 | -856 | -794 | -158 | -119 | -160 |
| 4.10 | -16 | -51 | -53 | -807 | -722 | -806 | -135 | -137 | -95 |
| 4.20 | -6 | -6 | -6 | -652 | -652 | -652 | -128 | -128 | -128 |
| 4.25 | 39 | 39 | 39 | -751 | -751 | -751 | -71 | -71 | -71 |
| 4.30 | 17 | 17 | 17 | -559 | -559 | -559 | -50 | -50 | -50 |
| 4.35 | 3 | 3 | 3 | -625 | -625 | -625 | 9 | 9 | 9 |
| 4.40 | 24 | 24 | 24 | -565 | -565 | -565 | -18 | -18 | -18 |
| 4.45 | 112 | 129 | 129 | -622 | -592 | -592 | 1 | 6 | 6 |
| 4.50 | -79 | -79 | -79 | -714 | -714 | -714 | -134 | -134 | -134 |
| 4.55 | -29 | -29 | -29 | -627 | -627 | -627 | -36 | -36 | -36 |
| 4.60 | 21 | 21 | 21 | -530 | -530 | -530 | -38 | -38 | -38 |

- **With the comparison.** At nine of the fourteen periods the three arms are the same. At the other five, `sop` less `none` is +8, 0, -22, -37 and +17 ps on the step model, +19, +15, +44, +1 and +30 ps after placement and -28, -5, -2, +40 and +5 ps after the setup repair (3.90, 3.95, 4.05, 4.10 and 4.45 ns): no direction.
- **With no comparison.** The same sweep with a build that takes every form the covers choose differs from `none` at eleven periods, and `sop` is worse on the step model at each of them, by 4 to 306 ps and 117 ps in the median, worse after placement at ten and worse after the setup repair at eight. A form is taken for the worst output slack of its cover by the cover's own times, and the timer of the step does not see that gain: at 4.40 ns the one region of round 1 (150 gates) has a worst output slack of -542.0 ps in the form of the netlist and -490.9 ps in the balanced form, the worst slack of the step model after the covers is -145.5 ps with and without the form, and the form costs 264 um2 (4 %). Judged against the netlist before it, the round is kept in both arms, and the next rounds work on another netlist.
- **With the comparison and no tie band.** The higher worst slack alone, with the area for equal slacks only, leaves two periods that lose: 4.40 ns (-88 ps on the step model, -247 ps after placement, -58 ps after the setup repair) and 4.45 ns (-148, -158 and +4 ps). At both, round 1 keeps a form that wins by 0.004 ps of worst slack (-161.702 against -161.706 ps) at 4 % more cell area, and the later rounds go worse. With the band, 0.15 % of the period by default, the two rounds of such a pair are a tie and the smaller one stays.
- **Not measured.** Which paths of the unit the cover and the timer disagree on.


**Measured, threads and the cost of the comparison.** `ibex.minimal` on ASAP7 at 1000 ps with the command above, four runs one after another in one job on one host: a build of main (commit 75b57a796) at 1 and at 16 threads, then the default on that commit at 1 and at 16. The load average at the start of the four flows was 16.9, 1.3, 4.8 and 1.2. For each build the Verilog after `synthesize` has the same digest at 1 and at 16 threads, and so has every file of the run directory but the flow file and the row of times; the worst slack and the cell area after `timing_legal` are -353.5 ps and 1999.9 um2 for main and -397.8 ps and 1960.0 um2 for the default (this period is one of the two pairs that lose in the table of the forms). The steps of `synthesize` are the steps `lower` to `verilog` of the harness; the peak memory is that of the run.

| build, threads | stage `remap` wall s | CPU s | steps of `synthesize` wall s | CPU s | step `timing_gp` wall s | CPU s | peak memory MiB |
|---|---|---|---|---|---|---|---|
| main, 1 | 4.2 | 4.1 | 26.2 | 25.3 | 391.3 | 391.7 | 4115 |
| main, 16 | 4.0 | 8.1 | 19.9 | 52.3 | 139.7 | 735.9 | 4381 |
| default, 1 | 7.2 | 7.2 | 31.2 | 30.5 | 183.2 | 183.4 | 1978 |
| default, 16 | 7.1 | 13.1 | 24.1 | 57.1 | 68.6 | 329.9 | 2076 |

The stage `remap` takes 7.2 s against 4.2 s at one thread, 1.7 times, for four rounds against four; the count of rounds that ran two and three times was not read. The peak memory of the step is 515 MiB against 516 MiB: one way of a round is live at a time. The parallel efficiency at 16 threads (CPU time over wall time times threads) is 0.13 for the stage `remap` of main and 0.12 for the default, 0.16 and 0.15 for the steps of `synthesize`, and 0.33 and 0.30 for the step `timing_gp`, where 16 threads are 2.8 and 2.7 times as fast as one. The stage `remap` is no faster at 16 threads: on a design of this size its covers are a small part of its time, so the figure says nothing about how the covers of a large design scale. The share of the wall time with one thread busy was not measured.

### The gain of a cell

Measured on a small block, because the cover of a block of a few cells can be compared with every cover a set of templates gives. The block is a chain of three carry merges with a sum and a result select behind it: $c_i = g_i \lor p_i c_{i-1}$, $s = p_s \oplus c_3$, $o = sel\,?\,s : d$. The carry $c_0$ is late. In the profile `flat` every other input arrives at 0. In the profile `ramp` the inputs $g_i$ and $p_i$ arrive one step in front of the carry of their stage (12 ps on ASAP7, 100 ps on sky130, below one merge delay) and $p_s$ one step behind the last, so every stage has one late input and side inputs that are not early. The output drives 5 fF (ASAP7) or 30 fF (sky130) and the inputs are driven by the smallest inverter. Kits, `dont_use` lists and wire knobs are those of `cargo xtask bench corpus pnr`. Each netlist goes through the floorplan at utilisation 0.2, the global placement and `optimize` at the stage `placed` with the phases `design_rules` and `setup`, and is timed by the placed timer (`correlate`, Steiner wires). The figure is the delay from the late input to the output in ps, one run each, deterministic.

The enumerated covers take one template for each merge (AND-OR, AND-OR-invert and OR-AND-invert cells, two NAND2, two NOR2, AND2 with OR2 or NOR2, with inverters on the side inputs where a template needs them), one for the sum (the XOR or XNOR cell, or NAND2 cells) and one for the select (a multiplexer cell, NAND2 cells, an AND-OR-invert cell): 950 netlists on ASAP7, 1274 on sky130, each simulated against the function.

The model against the timer on those netlists. The arrival of each netlist under a model is the longest path with the delay of the model on every pin, for the smallest cell of each function. The correlation is that of the model's arrival with the timer's delay over the netlists; the regret is the timer's delay of the netlist the model rates fastest minus that of the netlist the timer rates fastest:

| model | sky130 ramp | sky130 flat | ASAP7 ramp | ASAP7 flat |
|---|---|---|---|---|
| every cell at gain 4: correlation, regret | 0.74, 161 ps (26 %) | 0.74, 153 ps (25 %) | 0.74, 17.2 ps (16 %) | 0.74, 17.2 ps (16 %) |
| the same, the latest input on the fastest pin of a symmetric cell | 0.75, 170 ps | 0.75, 167 ps | 0.76, 1.2 ps | 0.76, 1.3 ps |
| every cell at gain 2 | 0.87, 19 ps | 0.87, 20 ps | 0.89, 0.5 ps | 0.89, 0.5 ps |
| the gain of the load, with no bound | 0.89, 62 ps | 0.89, 71 ps | 0.92, 0.5 ps | 0.92, 0.5 ps |
| the gain of the load between 1 and 4 | 0.93, 11.5 ps (1.9 %) | 0.93, 20 ps (3.3 %) | 0.95, 0.5 ps (0.4 %) | 0.95, 0.5 ps (0.4 %) |

On sky130 the line at gain 4 has `a21o_1` at 194 ps and `a21oi_1` at 225 to 240 ps, and `nand2_1` at 115 to 121 ps. After the sizing the timer has `a21o_1` at 152 to 173 ps, `a21oi_2` at 103 to 134 ps and a `nand2` at 40 to 55 ps: the nets of the chain have one sink and run at a gain of 1 to 2. The line at one gain puts the cell with an output stage of its own in front of the single-stage cell, and the timer has them the other way round.

The flow on the block, `map.cell_gain = target` against `load`, synthesis from the RTL of the block and the same placed steps:

| | sky130 ramp | sky130 flat | ASAP7 ramp | ASAP7 flat |
|---|---|---|---|---|
| `target` | 708.4 | 547.4 | 104.2 | 76.3 |
| `load` | 661.3 | 459.0 | 104.2 | 76.3 |
| fastest enumerated netlist | 614.4 | 605.8 | 110.5 | 110.2 |

With `target` the sky130 netlist of the profile `ramp` has `a21o_1` on the carry (169 ps) and `o21a_4` at the output (234 ps on 30 fF); with `load` it has `o21ai_1`, `o21bai_1` and `a21oi_2` on the carry (56 to 147 ps a cell) and two NAND2 at the output (224 ps). On ASAP7 both give the alternating AND-OR-invert and OR-AND-invert chain. Where the flow is faster than every enumerated netlist, synthesis has moved the late carry behind the early merges, which no template does.

The flow of the corpus, `cargo xtask bench corpus pnr` up to the legalisation at the period of the point, 16 threads, one run each, deterministic: `map.cell_gain = target` with `opt.restructure.size_new` and `opt.restructure.region_judge` off against `load` with both on. The worst slack is in ps: at the end of the stage `remap` on the gain timer, at the start of the placed optimisation on the placed timer, and after `timing_legal`.

| point | `remap` end, `target` and `load` | placed start, `target` and `load` | achieved period, `target` and `load` | cell area with `load` |
|---|---|---|---|---|
| ibex.minimal, ASAP7, 700 ps | -776.8, -763.9 | -865.5, -905.2 | 1151.7, 1221.4 | -4.1 % |
| ibex.minimal, ASAP7, 1000 ps | -486.5, -488.6 | -567.9, -664.6 | 1153.2, 1265.0 | -4.8 % |
| cv32e40p.default, ASAP7, 1000 ps | -358.1, -399.8 | -374.9, -433.6 | 1046.8, 1172.5 | -3.4 % |

`load` loses 70 to 126 ps of achieved period at the three missed points, and `synth.check` proves every output in every run. In synthesis the remap ends level with `target` on the gain timer at two points and 42 ps behind at the third, and the same netlists are 40 to 97 ps behind on the placed timer before the placed optimisation: the cover and the gain timer have no wire, and a netlist chosen for the low gains of nets of one sink does not keep them once its nets have wires and its sinks are sized. The placed restructuring loses too. A build that prices at the load in that phase only, with synthesis at `target` and the two knobs on, ends 63.1, 66.9 and 24.1 ps later at the three points, and its rounds are kept less often (one of three at ibex.minimal 700 ps, against four of four). The same build with the gain held between 2 and `h_t` ends 8.0 and 22.0 ps later and 1.1 ps earlier. On the placed timer the gates within 50 ps of the worst slack of ibex.minimal at 700 ps run at a median gain of 1.9 (a quarter below 1.2, a quarter above 4.6), and at 2.2 on sky130 at a period of 6000 ps, so the lower bound of 1 prices most nets inside a cover below the gain they have after the repair. What was measured on ibex.minimal with that build and does not remove the loss at both periods: no hold of the required times of the roots (51.0 ps later at 700 ps), a root held at its arrival on the timer (67.4 and 72.5 ps later), and a wire of 0.3, 0.6 and 1.0 fF a sink on the nets inside a cover (43.7, 53.2 and 2.0 ps later at 700 ps, 56.5, 34.7 and 76.1 ps at 1000 ps).

The same flow at five periods a point (the period and 0.5 and 1 % either side), `load` with the two knobs against the defaults, one binary: the median pair ends 69.6 ps later at ibex.minimal 700 ps (54.9 to 101.0), 105.8 ps later at ibex.minimal 1000 ps (22.1 to 126.8) and 123.7 ps later at cv32e40p.default 1000 ps (97.9 to 159.0); all 15 pairs are later, the cell area is 3.6 to 6.1 % smaller, and no output is unproved or different. At ibex.minimal 1600 ps both meet at three periods of three, with 2.1 % more area for `load`. At ibex.minimal on sky130 at 8000 ps the defaults meet at one period of three and `load` at two.

What `load` takes on ASAP7 explains the loss. Among the usable cells the single-stage cells exist only with large pins and at most one larger size (the AND-OR-invert cell of three inputs has pins of 0.96 to 1.13 fF and no larger cell, the NAND of two inputs 0.99 fF and one larger cell), the cells with an inner stage have pins of 0.37 to 0.58 fF, and `C_ref` is 0.48 fF. The fitted lines agree with the Liberty tables at gains 1 and 2 within about 1 ps at the reference slew, so the line is not the fault. In the covers of the remap of cv32e40p.default the cells within 20 ps of the worst slack of their cover are, most frequent first, the AND-OR cell, the XNOR, the OR-AND cell and the XOR with `target`, and the AND-OR-invert cell, the AND-OR cell, the full adder and the NOR with `load`; the netlist has a logic depth of 44 cells against 41. The cover prices the net of each of these cells at `C_ref` a reader: with the pins of the cells the cover itself chose, the median load of a critical AND-OR cell is 0.98 fF where the cover had 0.56 fF, of a NOR 1.45 fF against 0.48 fF, of a full adder 2.82 fF against 1.93 fF. And the placed flow cannot size what the cover chose: its setup repair gains 245 ps on the netlist of `target` and 175 ps on the netlist of `load`. On the Liberty tables a single-stage cell hands on a slew of 15 to 31 ps at gains 1 and 2 and a full adder 65 to 109 ps, against 8 to 15 ps of a cell with an inner stage, at a reference slew of 33 ps; the cover carries no slew.

Three changes of the price were measured on the flow, one run a point, and none removes the loss. With the loads of the nets taken from the pins of the cells of the cover of pass D, the run of cv32e40p.default ends 95.9 ps later than the defaults (125.7 ps without), and 69.0 ps later when pass D runs a second time on those loads; ibex.minimal at 700 ps ends 102.4 and 97.7 ps later (70.8 ps without). With 4.5 ps for each fF of a pin above `C_ref` added to the delay of the pin, cv32e40p.default ends 120.1 ps later. With the reach of a family read from the cell itself, so that the buffer stages of `target` are back above `h_t` times its own pin, it ends 152.1 ps later and ibex.minimal at 700 ps 134.4 ps later.

**Measured, what a single-stage cell gains.** `cargo xtask bench corpus pnr --stop-after legalize_new --timing-steps optimize_global,optimize_legal --threads 16` at the commit d85ecd3f96 of main, each point at five periods (the period and 0.5 and 1 % either side), four runs at a time on one host. The figure is the achieved period: the period minus the worst setup slack after the legal optimisation. A pair is an arm less the defaults at the same period. The arms are switches of one build that is not in the tree. The defaults give 1095.7, 1112.3, 1104.2, 1101.7 and 1077.4 ps at ibex.minimal on ASAP7 near 700 ps, a range of 34.8 ps; the range is 49.0 ps at cv32e40p.default near 1000 ps and 150.7 ps at ibex.minimal on sky130 near 6500 ps, where one run of five ran out of time.

The error of the line at one gain is real and the gain it hides is small. On the placed timer, over the 20 worst paths of the defaults at ibex.minimal 700 ps, a single-stage cell (an inverter, a NAND, a NOR, an AND-OR-invert cell) takes 17.2 ps in the median at a gain of 1.4 and a load of 1.7 fF, where the line at gain 4 has 34 to 40 ps; a cell with an inner stage takes 31.5 ps at a gain of 2.3. A net of one sink has 0.1 fF of wire. The cells are faster than their lines at the loads they have, by 2.5 ps for a single-stage cell and 6.8 ps for a cell with an inner stage, because the slews are 15 to 20 ps and the reference slew is 33 ps. The OR of five inputs is 58.7 ps on the line at gain 4 and 49.7 ps at gain 1, and the NOR of three inputs with the NAND of two behind it 77.1 and 36.8 ps. But the pins of the two single-stage cells are 1.32 and 0.99 fF against 0.51 fF: with each pin above `C_ref` charged to its driver at the slope of the cell itself, the pair is 44.7 ps against 49.9 ps. The tree of single-stage cells is 5 ps faster, not 20, and in every arm below the read of the register file keeps its OR cells of four and five inputs.

| arm | ibex.minimal ASAP7 700 ps | cv32e40p.default ASAP7 1000 ps | ibex.minimal sky130 6500 ps | cell area, ibex.minimal ASAP7 1200 ps |
|---|---|---|---|---|
| a round of the remap both ways, `target` and `load`, the timer of the step keeps one | -10.2 ps, 4 of 5 earlier | +7.3 ps, 1 of 5 | +131.4 ps, 1 of 4 | +0.91 % |
| `load` in the placed restructuring, only for a cell with a larger size | +28.2 ps, 1 of 5 | | | |
| the same, with the pin above `C_ref` charged at the slope of the cell | -6.8 ps, 4 of 5 | -6.1 ps, 3 of 5 | -2.4 ps, 2 of 3 | +0.43 % |
| the same in synthesis and in the placed restructuring | +9.6 ps, 1 of 5 | | | |

The cells are the median pair and the pairs that end earlier; the area is the median pair where every run meets. On sky130 one run of five ran out of time in the defaults and in the third arm, at different periods, which leaves four and three pairs. No arm ends earlier by more than the range of the defaults at any point, and both arms that were run at the met point are larger there. No output is unproved or different in any run.

- **Deep trees of cells that cannot be sized.** Confirmed as the way `load` loses, rejected as a cure. At ibex.minimal 700 ps `load` with `opt.restructure.size_new` ends at 1139.7 ps against 1104.2 ps. Its 20 worst paths have 44.7 cells against 38.6: 18.6 single-stage cells against 11.8, 18.1 cells with an inner stage against 16.9 and 7.0 buffers against 8.9. The single-stage cells are added, the other cells do not go. 59 to 76 % of the single-stage cells on these paths are the largest of their family. The low price only for a cell with a larger size, the second arm, does not remove the loss.
- **No slew.** Confirmed and small. A cell behind a single-stage cell has an input slew of 19.0 ps and is 4.7 ps faster than its line; behind a cell with an inner stage it has 14.7 ps and is 6.7 ps faster: 2 ps a stage. No arm has a slew term.
- **Loads inside a cover.** Confirmed as the largest part. A net of one sink is priced at `C_ref`, 0.48 fF, and the single-stage cells on the worst paths drive 1.4 to 2.2 fF in the median, the pins of other single-stage cells. Charging the pin takes the placed restructuring from 28.2 ps later to 6.8 ps earlier at ibex.minimal, which is inside the range of the runs, at 1.4 % more cell area there.
- **The buffer stage.** Rejected. The netlist of `load` gets 224 buffers in the buffer step against 252 and has fewer buffers on its worst paths.
- **The phase.** `load` in synthesis alone, with the placed restructuring at `target`, ends at 1102.6 ps against 1104.2 ps with 2.5 % more cell area: the placed restructuring covers the critical gates again, so the price that decides the cells of the worst paths is the one of that phase.
- **The timer of the step as the judge.** A round of the remap that is run at both prices keeps the cover of `load` in 48 of 136 rounds. The netlists end the remap 25 to 222 ps better on that timer at the centre periods and are 100 ps behind at the start of the placed optimisation at cv32e40p.default: the timer of the step has the pins of the cells and no slew, and does not rate this choice as the placed flow does.

So the knob is off by default: the block above is no flow, and on the flow `load` loses on the kit measured.

## Revisit when

`map.cell_gain` stays `target` while `load` loses on the placed flow of the corpus ("The gain of a cell" under Evidence). It becomes the default when the achieved period after the legal optimisation is better in the median of five perturbed periods by more than the range of the runs of the defaults at the missed points, and the met points stay met and no larger. The loads of the pins of the cells that read a net do not remove the loss on their own, a low price only for a cell with a larger size does not, and a round judged both ways by the timer of the step does not ("Measured, what a single-stage cell gains"). The nearest price is `load` in the placed restructuring with the pin of a cell above `C_ref` charged to its driver: it ends 2 to 7 ps earlier in the median at the three missed points, inside the range of the runs, with more cell area. With the pins charged a tree of single-stage cells is about 5 ps faster than the wide cell it replaces, so a price that wins has to be right to a few ps a cell: it needs the slew a cell hands on (2 ps a stage) and the pins of the cells the cover chose as the loads of its nets.

- Another `MatchDelay` (the family line, the sizeless gain from the structural load over the family's input capacitance, load bins) correlates better with slack after sizing on every kit.
- Cover reference counts with a recheck correlate better than the structural load, or the fanout term moves no gate result.
- Arrival ranking alone meets the loose-constraint area gate: the area slot goes.
- Per-slack-class weights, a WNS-relative or percent-of-cells selection, level or pin-capacitance terms, or a tie tolerance above 0 win the frontier: they become the defaults.
- K above 1 does not move the frontier at the named points: K stays 1 and the memory goes.
- Endpoint cones or a full remap win the loose-constraint area at equal delay, or the splice boundaries cost more area than a full remap gains.
- A region-only read-back finds every injected bug that the module read-back finds.
- A corpus design where mapping each copy for its own times wins delay by more than the area it costs.
- Structural choices in the mapper land: cut sources change, the passes do not.
- `opt.remap_timing.decompose`: on the measurement of the forms, the median of the worst slack after legalisation with the default is worse than that of main at a missed point, or a pair is worse by more than the range of the runs of main. The default then goes back to the best value of that measurement.
- The judge of the two rounds: a judge that predicts the worst slack after placement better than the timer of the step (a trial placement of both rounds, or a model of the wires the placed steps add) replaces it when it keeps more of the gain of the forms with no comparison on `cv32e40p.default` and loses at no period of the small unit.
- Judging per region: a round that keeps the form of each region whose own cone the timer rates higher, in place of all forms or none, changes the rule when it keeps that gain at the cost of one timer read per region.
- Sizing before the remap: when the cells of a region are sized before its forms are covered, the times of a cover and of the timer of the step are closer, and the comparison may find nothing to refuse; the second and third run of a round then go.
- The time of the stage `remap` becomes a visible part of `synthesize` on a design of the corpus: the round with the forms is then kept in a fork while the other runs, in place of being made again.
