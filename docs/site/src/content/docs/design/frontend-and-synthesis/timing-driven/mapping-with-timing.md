---
title: Mapping with timing
description: The delay of a match, the structural load model, the delay-ranked cuts and passes, area recovery under required times, the critical-set selector, scope and splice, shared modules, register builds, K covers per node and the cover objectives.
---

This page states the design the code follows; part of it is built. The area mapper is on [Technology mapping](/design/frontend-and-synthesis/technology-mapping/): priority cuts ranked by area flow, an area-flow pass and two exact-area passes, with the smallest cell of each class.

**Built.** `synth.map` with `map.objective = delay` maps again over the netlist of an earlier area map (`SYN0412` without one) and replaces it in one transaction. It reads the boundary times of each module from the provider and runs, per module, the cuts ranked by arrival with the area slot, pass D, the required times with relaxed outputs (`SYN0410`), the area-flow pass and both exact-area passes under the required times, and the forward check after each pass (`SYN0411`). Times are integer femtoseconds. The delay of a match is `CellLine`, the default `MatchDelay`, with the structural load and the fanout term; the wire term reads the wire model, which is `none` today. Knobs: `map.objective` (`area`, `delay`), `map.gain`, `map.fanout_term`, `map.relax` (`per_output`, `worst`), `map.load_rounds` (0 to 4, default 0), `map.timer_rounds` (0 to 3, default 0). A netlist with a module instantiated more than once needs `design.uniquify` before the delay map, as the timer does (`TIM0101`); the times of the first copy are used. The new netlist is written with one module per Bit IR module and copied again in the same transaction by `design.uniquify`, so every copy of the input comes back with its name, its copy link and the cover of its module, and the timer accepts the result.

No default flow runs the delay map (see "The default flows map once, for area").

**Built too.** `map.scope = critical | noncritical` with the critical-set selector, the region cover, the splice and the map record, for every copy of a shared module (below).

**Not built yet.** The library view, `ModuleTimes` slack and WNS, register builds on the model, K covers, `area_delay`, `map.tie_tolerance` and the read-back stamps. One simplification of the built part: the leaves of a symmetric cell keep the wiring of the area mapper (the lower node on the lower pin), so a late leaf is not moved to a faster pin; arrivals are exact for that wiring.

## Decision

### The default flows map once, for area

The default flows run the area map and no second map for delay. The delay objective (`map.objective = delay`) and the scoped remap are explicit choices; `bench corpus synth --buffering delay-map` and `bench synth-compare --delay-map` run the whole-design delay map after `design.uniquify` for comparisons.

The whole-design delay map covers every module again under the gain-mode required times, so logic that has slack is covered again too and the area choices of the area cover are undone. Measured on main at 97edfd7a7 (sky130, default settings: both logic optimisation scripts on, `map.multi_output = on`, `--threads 4`; `bench corpus synth` for the area map alone, `bench synth-compare --delay-map --no-equiv` for the flow with the delay map after `design.uniquify`; every figure is read from the same steps in both flows). Area is in um2 and counts each module once at the map and every instance in the written netlist; the slack is the worst setup slack at the design period of step `timing_correlate_design` (our timer, `correlate` delay mode, no wires) and the longest path is the worst setup path of step `timing_correlate` (10 us period):

| Design (period) | Flow | Area at the map | Written netlist | Cells | Repair buffers | Worst slack | Longest path |
| --- | --- | --- | --- | --- | --- | --- | --- |
| `ibex.minimal` (13 ns) | area map only | 118 814 | 130 927 | 16 396 | 215 | -2.334 ns | 15.21 ns |
| `ibex.minimal` (13 ns) | with delay map | 126 315 | 137 770 | 17 820 | 222 | +1.452 ns | 11.43 ns |
| `cv32e40p.default` (14 ns) | area map only | 171 731 | 176 750 | 23 659 | 265 | -0.341 ns | 14.27 ns |
| `cv32e40p.default` (14 ns) | with delay map | 173 674 | 178 754 | 24 300 | 268 | +1.857 ns | 12.02 ns |

On `ibex.minimal` the delay map adds 7 501 um2 at the map and 6 843 um2 in the written netlist (+5.2 %) and breaks 57 of 236 full adders and 38 of 89 half adders apart again (179 and 51 remain at its output), and it relaxes 486 outputs; counting every instance at the map, the area goes from 126 035 to 133 776. On `cv32e40p.default` it adds 1 943 um2 at the map (+1.1 %) and 2 004 in the written netlist (full adders 599 to 497, half adders 70 to 115). On a design inlined into one module the delay map adds 5 to 6 % of area.

The area map alone misses the period on both designs; the delay map gains 3.79 ns of slack on `ibex.minimal` and 2.20 ns on `cv32e40p.default`. The default flow takes the smaller netlist and the missed period.

**Revisit when** a timing step remaps only the gates that limit timing, steered by the gain estimate before buffer trees exist, and its added area on `ibex.minimal` and `cv32e40p.default` is well below that of the whole-design delay map at the same slack.

### Time unit

Every arrival, required time and delay inside the mapper is an `i64` in femtoseconds. Library delays (`f64` picoseconds) are rounded once per table entry and provider times once at the entry, both round-half-even. An infinite required time is `i64::MAX`; additions and subtractions saturate. $\mathrm{arr} + d \le \mathrm{req}$ and $\mathrm{req} - d$ are then exact, so the incumbent of a node always meets the required time computed from it and no pass makes an output late by rounding.

### Library view

The mapper reads an explicit library view: the set of usable cells, given by the threshold-voltage classes allowed and by `dont_use`. The view is an input of the pin-delay table and of matching, and it is recorded per run in the step record (class list and hash). By default it holds every usable cell of the loaded libraries. Kits with several threshold-voltage flavours of each cell need it so that a run states which flavours it priced and placed (knob `map.library_view`).

### Delay of a match

The trait `MatchDelay` gives the delay of a match per pin and the cost of its fanout, both for a given load:

- `pin_delay(cell, pin, load)`: the delay of the arc from `pin` to the output of `cell`;
- `fanout_delay(load, cell)`: the delay of the fanout of a candidate whose root cell is `cell`.

The default implementation is the gain-based line of the cell that the cover places. For each usable cell and input pin, $d = p + g\,h_t$: the logical-effort line of the cell's fitted plane at the reference slew (see [Delay model](/design/library-and-delay/delay-model/)), at the target stage gain `h_t` (`map.gain`, default 4, the fanout-of-4 point [@sutherland99]), the larger of rise and fall. It ignores `load` in `pin_delay`. Per NPN class the mapper uses the smallest usable cell of the view, the one it places. A table per module holds `d` per cell and pin, and the NPN wiring of a match gives the pin of each leaf, so arrivals are exact per pin. Inverters of a phase cost their own `d`.

The default model assumes that buffering and sizing hold each stage near `h_t`; that step is required after delay mapping (see [Sizing and buffering](/design/frontend-and-synthesis/timing-driven/sizing-and-buffering/)). The verdict is always the timer on the netlist.

### Load and fanout term

One structural load model serves every pass and the cut enumeration, so arrivals and required times of all passes agree:

- The load of a node is $C = s\, C_{ref} + C_{pts} + C_{wire}$. `s` is the number of logic sinks of the node in the Bit IR. `C_ref` is the reference input capacitance, a parameter of the `MatchDelay` model (default: the smallest input pin capacitance of the smallest usable 2-input AND cell). `C_pts` is the pin capacitance of the node's cut-point sinks: the library capacitance of each input pin of a flop, latch, clock gate, fixed cell or tri-state cell that the node drives, and for output ports and instance inputs the load the provider gives outside the module (the `set_load` of a top port, the input pins behind an instance or behind an output port of the module, as the timer sees them, the late load of the larger edge), shared among the port and instance sinks of the literal. A port or instance sink without a provider load counts as one `C_ref`. `C_wire` is the capacitance that the wire model returns for the net's shape (sink count, pin capacitance and, when known, sink positions). Both phases of a node take the same structural load. With `map.load_rounds` above 0 each phase has the load estimated from the cover before (next section).
- The fanout is costed per candidate: `fanout_delay(C, cell)` takes the candidate's own root cell. In the default model, when $C > h_t\, C_{in}$ with `C_in` the largest input pin capacitance of that cell, the root gets the delay of an ideal buffer tree: `n` stages of the reference buffer at `h_t`, `n` the smallest integer with $C_{in}\, h_t^{n+1} \ge C$ [@sutherland99; @rezvani03]. The count uses repeated multiplication, so it is the same on every platform. One function computes the stage count for the mapper and for the provider's `gain` mode.
- A wire with resistance adds the lumped delay $R_{wire}\left(\frac{C_{wire}}{2} + C_{pts} + s\, C_{ref}\right)$.
- Cover reference counts are not used for the load. The real loads are the job of buffering and sizing; the term tells the cover what they build.

A select that drives thousands of loads is then not costed as one stage.

### Load estimate

With `map.load_rounds = n` above 0, the delay map covers each module once as above, then `n` times more. A round reads the cover before it: the load of each phase of each node is the sum of the input pin capacitances of the cells that read that phase (an inverter reads the other phase) plus the capacitance of the sink of each of its demands (`netlist::cover_loads`), with the wire capacitance of the structural shape added. A phase the cover did not read keeps the structural load. The round covers with the same cuts and groups, and the delay of a pin is read at that load: the line between its delay at load 0 and at `h_t` times the pin capacitance, held at the latter above it (`CellLine::load_aware`; the fanout term prices what lies beyond). At a load of `h_t` times the pin capacitance it is the delay of the model without loads, below it it is smaller. The delay of a cell at the gain of its net is the logical effort model [@sutherland99]; reading delay at the load of the net, with the loads of the cover before, is the load-dependent mapping that [@rudell89] treats with load bins. The last cover is kept, also when it is worse than the one before; its recorded times (`SYN0410`) are those of its own pricing. The node loads and the estimate are sized by the nodes of the module, one extra cover per round and module in the same task, so the result does not depend on the thread count. The scoped maps and `map.objective = area` ignore the knob (`SYN0424`).

### Timer feedback

With `map.timer_rounds = n` above 0 the delay map is made `n` times on a scratch copy of the database before the map that is kept. Each trial map is written, copied by `design.uniquify`, buffered as `opt.buffer` does (trial placement, so the timer sees the netlist the map ends as and not the unbuffered fanout) and timed with the NLDM timer. The timer gives two things per module. At each input it gives the arrival it sees, which is later than the arrival the cover assumed where upstream logic grew in buffering (the times of the first map come from the unbuffered area netlist); an input takes the later arrival of the two. At each demand of the cover that has a required time it gives the slack at the driver of its net. The arrival of the cover at that demand plus this slack is the latest arrival that meets the period under the timer, but the slack also contains the lateness of the inputs, and every module on a path sees the same lateness: charged to each output, a stretch of path that the timer found late is paid for again by every module after it. So the output time is the arrival of the cover plus the slack plus the largest lateness of the inputs of the module, which is already in their arrival, and it is the earlier of that and the time the output had (`ModuleTimes::calibrated`). The lateness is the largest over all inputs of the module, not the one in the cone of the output, so an output whose cone holds only on-time inputs gets room it does not have and a miss in its own logic can stay hidden; the period is met on all four designs, and a per-output lateness needs the support of each output from the cover. Splitting the slack of a path among its elements is the zero-slack algorithm [@nair89]; it is not done here, because the times are only tightened and the slack that is left is not spent. A time is only moved earlier, so no slack is spent that the timer does not see. The map that is kept is the last one, with the self-check, the commit and the notes of a delay map; the trial maps leave nothing in the design. The method follows the layout-driven mapping of [@pedram91], where a map is judged on the measured netlist and made again with what the measurement found; here the measurement is the timer on the buffered netlist and the number fed back is the slack. The serial part is the slack query per demand, one bounds query per module and the merge by literal (sorted, so a module costs its demands and outputs), small against a map. The timer slack is the worst over the scenarios, the input arrival the latest, and the first copy of a shared module, as the provider does for the times, so a copy on a worse path is not judged. Memory is that of one more design copy and a whole-design timer, held while a trial runs, so the peak is about twice that of the map without it and is not bounded by threads times the largest unit (an exception to the rule, stated here). `map.timer_rounds` is ignored by the area map and the scoped maps (`SYN0425`).

### Arrival of a candidate

The maximum over its leaves of the leaf arrival plus `pin_delay` of that pin, through the NPN wiring, plus `fanout_delay` of the root. Arrivals at cut points come from the [provider](/design/frontend-and-synthesis/timing-driven/slack-and-wire-models/).

### Cuts

In delay mode cuts are ranked by arrival, then area flow, leaf count and leaf IDs [@mishchenko07]. Area mode keeps today's ranking.

- The cut arrival uses the cell the cover places, pin-blind: the latest leaf arrival plus the slowest pin of that cell, plus one inverter when no match of that cell gives the node without a negated input or output. It is an estimate for the ranking, not a bound of the arrival the cover computes: the inverter is priced at the load of the node without its own fanout term, and an input inverter at the load of the node instead of its leaf. A cut whose function is a wire or a constant has no cell and ranks last. Cell, slowest pin and inverter are found once per truth table.
- The node arrival during enumeration is the arrival of its best-ranked cut plus the node's fanout and wire term, as in the cover.
- The best area-flow cut of each node is always kept (the area slot). Like the fanin cut, it replaces the worst kept cut, so a node keeps at most `priority_cuts` + 1 cuts, the trivial cut included. When both are missing they take the last two places; with `priority_cuts = 1` the fanin cut wins. The area flow of a node is the least of its kept cuts.
- `CutRank` selects the ranking: `Area`, or `Arrival` with or without the area slot. `synth.map` with `map.objective = delay` uses `Arrival` with the slot.
- The cut arrival is an `i32` in femtoseconds in the padding of the cut record, which keeps its size.

### Passes

1. **Pass D, delay-optimal.** Per node and phase, the candidate of least arrival; ties by area flow, then cut rank, cell ID and candidate order. Pass D alone is the delay-optimal cover under the model [@kukimoto98].
2. **Required times.** At cut-point outputs, from the provider. An output whose pass-D arrival exceeds its required time is relaxed to that arrival (the best the model can do) and counted in a note per module (`map.relax = per_output`); with `map.relax = worst`, a module with a miss holds every output to at least the latest delay-optimal arrival of the module, whether or not that output missed. Required times propagate backwards over the chosen cover in reverse topological order, per phase: $\mathrm{req}(\mathrm{leaf}) = \min_{\mathrm{user}} \left(\mathrm{req}(\mathrm{user}) - d(\mathrm{pin})\right)$.
3. **Area recovery under required times.** The area-flow pass, then the two exact-area passes, each choosing per node among candidates whose arrival meets the node's required time. The incumbent always qualifies. A node newly used in a pass has an infinite required time until the next backward pass; its users check it on its actual arrival. Arrivals and required times are recomputed after each pass [@mishchenko07b; @chen04; @manohararajah06]. With infinite required times these are today's passes on the delay-ranked cuts.
4. **Forward check.** After each pass every output meets its required or relaxed time. A miss is an error code, not a fallback.
5. **Groups.** With `map.multi_output = on` a cell with several outputs (a full or half adder) is a candidate of both its roots. A root on it arrives at the latest over the inputs its output depends on of leaf arrival plus the arc from that input pin to that output pin, plus the fanout delay of the cell at the load of the root; the required time of a used root goes back to the leaves through the same arcs. Pass D and the area-flow pass judge each root on its own arrival; an exact pass decides the group at its later root and takes a state only if every used root meets its required time and the earlier root is no later than before. Groups are not taken by the scoped maps.

Ranking compares integers for times and `f64::total_cmp` for area. A cell without a usable line or area is not a candidate, so no NaN reaches a ranking.

```mermaid
flowchart TD
  view["Library view: usable cells"] --> md["MatchDelay: pin delay, fanout delay"]
  prov["Provider: arrivals, required times, slack, WNS"] --> cuts["Cuts ranked by arrival, area slot"]
  md --> cuts
  cuts --> d["Pass D: least arrival"]
  d --> req["Required times, relax missed outputs"]
  req --> af["Area flow under required times"]
  af --> ex1["Exact area under required times"]
  ex1 --> ex2["Exact area under required times"]
  ex2 --> chk["Forward check"]
  chk --> splice["Splice into the netlist, write the map record"]
```

### Objectives

`map.objective = area | delay | area_delay`. `area` is today's mapper, bit for bit. `delay` runs the passes above with lexicographic ranking. Each objective is a `CoverObjective`: the ranking and the acceptance rule of a pass.

- `rank(a, b)` compares two candidate views. A view holds the arrival, the node's required time and slack, area flow or exact area, cut rank, cell, input pin capacitance and level; power and wire length are optional fields.
- `accept(candidate, required)` is the feasibility rule.
- `area_delay` ranks by $w_a \frac{\mathrm{area}}{A_{norm}} + w_d \frac{\mathrm{arrival}}{D_{norm}}$ (`map.weights`). `A_norm` and `D_norm` are library constants (area and `d` at `h_t` of the smallest 2-input AND cell), so weights carry across designs. Weights can differ per slack class, the classes given by the critical-set selector; a normalised multi-term form [@kudva02] uses the same view.
- `map.tie_tolerance` is a tolerance in integer femtoseconds (default 0): two arrivals within it tie and fall to the next key. At 0 the ranking is exact.

### Times per module

The command asks the provider serially, before the parallel module tasks, and hands each task a plain `ModuleTimes`: arrival per input literal and required time per output literal in femtoseconds; on every delay run also the WNS and, optionally, the slack per node; optionally the position of each cut point. Tasks never hold the provider and stay pure functions of their inputs.

- **Scenarios.** Per cut point the maximum arrival and the minimum required time over scenarios. With one scenario this is exact; with several it is pessimistic.
- **Delay mode.** Mapping runs ask the provider in `gain` mode: on a flat design the boundaries are registers and ports, whose times hardly depend on the mode, and on a hierarchical one the `nldm` budgets of an unbuffered first netlist are dominated by fanout slew. X8 (below) keeps `gain`; the S1 gate confirms it from the correlation after place and route.
- **Missing values.** A missing arrival is 0 and counted in the relax note; an infinite required time is unconstrained.
- **Positions.** Cut-point positions in `ModuleTimes` and sink positions or a bounding box in the wire model's net shape are empty before placement. A wire-length term of the candidate view reads them when the mapper runs after a trial placement.

### Experiment decisions

Measured on ibex-small with our timer only (see Evidence); the placed-and-routed verdict and metric C wait for the OpenROAD and OpenSTA harness.

- **X1, cut ranking.** Arrival ranking with the area slot stays the default. Arrival ranking alone meets the loose-constraint area gate on ibex-small (+0.74 %) but the slot uses 0.2 to 0.7 % less area at every period at equal or better WNS; ranking per node by the first netlist's slack keeps the area cover at the design period but loses up to 61 ps of WNS against the slot at tight periods. Map CPU does not differ measurably.
- **X2, target gain.** `map.gain` stays 4: gains 3 to 6 differ by less than 0.5 ns in gain-mode WNS, and area grows with the gain.
- **X8, provider delay mode.** Required times come from the provider in `gain` mode. `nldm` on the unbuffered first netlist relaxes 2700 to 3000 outputs even at the design period and gives a worse WNS at more area.
- **X4, load and wire term.** `map.fanout_term` stays on, with cut-point sinks at their own pin capacitance. With arrival-ranked cuts it gives a better gain-mode WNS than no fanout term at 17.5, 10, 8 and 6 ns (by 0.15 to 0.63 ns; 54 ps worse at 12 ns) for 2.4 to 4.3 % more area at 12 to 6 ns (equal at 17.5 ns). Against cut points at `C_ref` it gains 0.10 to 0.19 ns at 10 to 6 ns and loses 0.26 ns at 12 ns, for up to 0.4 % more area. The wire term waits for a wire model with a wire; S2 buffering and sizing can change the balance.
- **X10, load estimate (`map.load_rounds`).** Stays 0. Measured on the corpus flow (sky130, `bench corpus synth`, `map_delay` with the knob set for the whole flow, timer `correlate`, no wires, area and cells of the written netlist; load average 50 to 180 on a shared host, so the CPU times are upper figures and wall times mean nothing). The loads of the map at the gain (ibex.minimal, all modules, first cover of round 1): the median load is 0.25 to 0.5 of `h_t` times the pin capacitance (about 9.5 fF at the gain 4), the 10th percentile 0.2 and the 90th 1.0 to 1.5; on the longest path of each of the larger modules most nets carry 2 to 10 fF, a few 30 to 90 fF (high fanout nets that buffering splits later). So the gain prices a typical arc at 2 to 4 times its load and a high fanout arc below it. Off against 1 and 2 rounds, longest path (ns) / area (um2): `ibex.minimal` 12.83 / 135,898 against 13.04 / 135,322 and 13.04 / 135,441; `cv32e40p.default` 12.18 / 253,000 against 14.16 / 248,397 and 13.94 / 247,743; `ibex.full` 19.26 / 2,894,495 against 20.16 / 2,901,325 (both rounds); `cvfpu.full` 44.19 / 1,684,175 against 48.11 / 1,676,771 and 49.66 / 1,675,392. The map CPU grows by 1.6 to 2.4 times (cvfpu.full 39 s, 63 s, 88 s) at the same peak memory. The longest path is longer on every design, the area 0.4 to 1.8 % smaller on three. The numbers fit the area recovery: the required times come from the timer at the design period, the delay of the cover at the gain is above the real delay, so the baseline leaves real slack unspent (WNS at the design period +0.1 to +3.8 ns); with the loads the model is closer to the timer, the recovery spends the slack, and the WNS ends at -0.1 to -0.4 ns on ibex.minimal, cv32e40p and ibex.full and -0.1 to -1.7 ns on cvfpu.full: the estimate overshoots the period by a small amount. A rule that takes the knob on only if no longest path grows fails on all four. With `map.multi_output = on` and one round the longest path is 12.21 (ibex.minimal), 14.16 (cv32e40p), 19.86 (ibex.full) and 47.23 ns (cvfpu.full) against 12.26, 12.48, 19.22 and 44.86 ns with groups and no round (areas 133,394, 244,949, 2,885,402 and 1,656,553 um2 against 135,085, 248,814, 2,874,112 and 1,664,316), so the decision of `map.multi_output` is unchanged. The netlist of ibex.minimal with one round is byte for byte the same at 1 and 8 threads, and every row passes `synth.check`. What would change it: a pass that spends only the real slack, or a margin from the timer's own error on the same loads (X11 measures the first).
- **X11, timer feedback (`map.timer_rounds`).** Stays 0. Measured on the same flow as X10 (sky130, `bench corpus synth` with the settings read back from each run's `sets.txt`, the corpus flow with buffering, period of the variant, correlate timer after buffering, no wires, 8 threads, area of the written netlist; load average 20 to 140, so CPU counts are valid; the wall times quoted below are of single trial runs and only show shares). Area (um2), WNS at the period (ns), longest correlate path (ns, data arrival), CPU of the delay map (s) and its peak memory (MiB), with `map.load_rounds` 0 (off), 1, and 1 with `map.timer_rounds = 1`: `ibex.minimal` 136,425, +1.20, 11.74, 3.9, 103; 136,283, -0.10, 13.01, 6.3, 115; 136,253, +0.59, 12.32, 19.8, 198. `cv32e40p.default` 256,001, +1.71, 12.17, 6.1, 177; 251,857, -0.30, 14.24, 9.1, 178; 251,879, +0.18, 13.70, 45.7, 304. `ibex.full` 2,893,305, +0.92, 18.81, 21.4, 669; 2,891,972, -0.16, 20.02, 44.7, 627; 2,894,948, +0.58, 19.28, 326.4, 1419. `cvfpu.full` 1,680,818, +3.26, 44.74, 28.5, 530; 1,675,528, -1.14, 49.14, 48.5, 526; 1,677,747, +0.56, 47.44, 259.3, 1194. Every row passes `synth.check`. The netlist of `ibex.minimal` with one round is byte for byte the same at 1 and 8 threads. What it shows: with the loads the area recovery spends the slack up to the period of the model and the timer finds the result 0.1 to 1.1 ns late (X10); with one round the timer holds the recovery and the period is met on all four; the area is below that of the map with neither knob on three designs (by 0.1 to 1.6 %) and 0.06 % above it on `ibex.full`, and within 0.2 % of the map with the loads alone on every design. The cost is the remaining problem: a trial is a whole run of `design.uniquify`, the delay map, `timing.drc` and `opt.buffer`. On `ibex.full` the flow costs 311 CPU s more with the knob (717 against 406 s) and the delay map 305 s more than without (326 against 21 s); the buffer step of the flow itself is 244 s, and in a trial run (wall, with the loads of the host) the trial map takes 22 s, the buffering 33 s and the timer with the slack queries under 1 s. So the delay map takes 5 to 15 times the CPU and about twice the memory, and the flow 1.8 times the CPU of the flow without the knob (717 against 406 s). A trial placement is about 90 % of the buffering time (trial buffering wall time, with and without it: `ibex.minimal` 2.0 s and 0.2 s; `cv32e40p.default` 6.8 s and 0.5 s). Charging the whole slack at every output fails: the timer slack at an output contains the lateness of the inputs of its module (the first times come from the unbuffered area netlist, and buffering and the NLDM timer see upstream logic 1 to 3 ns later), and every module on a path sees that lateness, so each tightened its outputs by it. On `ibex.full` 17 modules lay on one path that missed the period by 0.53 ns (`ibex.minimal`: 13 modules, 0.23 ns), and each tightens its outputs by up to 2 to 10 ns (`id_stage` 10.1 ns, `alu` 9.6 ns, `controller` 8.5 ns), which gives 2,962,540 um2 (2.4 % above the map without loads) and a WNS 1.70 ns above the period. So the arrival of the timer at the inputs is now taken, and the output time is moved later by the largest lateness of the inputs, so a stretch of path is charged in the module that has it. Not used: relaxing the times both ways from the timer (`min` dropped): the area falls (`ibex.minimal` 135,725, `cv32e40p.default` 244,690, 4.4 % below the map without loads) but the period is missed by 0.84 and 0.56 ns, because every module on a path then spends the same slack, so relaxing needs the slack of a path split among its modules first ([@nair89] distributes it); the trial with `opt.buffer.topology = logical` (no trial placement): the unbuffered fanout makes the timer too late and the times too tight, `ibex.minimal` 138,525 um2 (+1.5 %) and `ibex.full` 3,878,181 um2 (+34 %); the NLDM timer on the unbuffered trial netlist (the fanout of unbuffered nets dominates the error: `ibex.full` grows to 500,091 cells, 3,841,005 um2); the gain mode of the provider on the trial netlist (no tightening: it is the model the map already reads, and the netlist stays 0.1 to 0.3 ns late); the NLDM timer with the buffered-net model (`timing.buffered`) in place of the buffering (it finds an error of the model but not at the endpoints that decide); a second round (`cv32e40p.default` -0.02 to +0.04 ns at the same area, no better than one). The rule is that the knob is on by default only if the WNS at the period is not negative on all four, the area is below that of the map without loads on all four and the CPU of the trial is in proportion to the change: the first holds, the second misses on `ibex.full` by 0.06 %, the third does not, so the default is 0. What would change it: a trial that re-buffers and re-times only the cones the new map changed (incremental buffering and timing, so the cost follows the change), and the slack of a path split among its modules, which would also let the times relax where the timer finds room.
- **X9, relaxing missed outputs.** `map.relax` stays `per_output`: each missed output is relaxed to its own pass-D arrival. The variant `worst` (every output of a module with a miss relaxed to at least the worst pass-D arrival of the module) uses 2.6 to 14.6 % less area at 12 to 6 ns but loses 0.7 to 1.1 ns of gain-mode WNS, because it recovers area on paths that pass D met. Both are equal at the design period. It changes if `worst` keeps the WNS of `per_output` on the placed-and-routed verdict or after S2 sizing.

### Critical-set selector

One selector picks the critical gates for the scope and for the slack classes of the objective (`map.critical`):

| Mode | Picks |
|---|---|
| `slack` (default) | Gates whose output slack is below `map.critical_slack` |
| `wns_range` | Gates whose slack is at most `WNS + r * abs(WNS)`, `r` = `map.critical_range` |
| `percent_cells` | The `map.critical_percent` percent of gates with the worst slack (rounded up), ties by instance ID |

The slack of a gate is the provider's slack at its cover root; the WNS is the worst gate slack of the design. A gate without a finite slack is never picked by `slack` or `wns_range`.

### Scope and splice

`map.scope = all | critical | noncritical`. A scoped map reads its regions from the netlist as it is now, never from a table of an earlier map, so it works after `design.flatten`, a resize or a buffer step.

- **Gates.** A gate is a library cell whose name is `g<k>` (the part after the last `/` of a flattened name), whose Liberty function is a truth table of one to six inputs (a cell with several outputs counts once), that is neither a buffer nor a tie cell and is not a cell the RTL instantiated. Every other cell, a buffer included, is a leaf. A gate that was resized or swapped is read with its master as it is now.
- **`critical`.** The seeds are the gates the selector picks. The region is the seeds plus `map.scope_halo` levels of the gates that drive their inputs (default 1), so the cover can restructure: the epsilon-critical network of [@singh88]. The region is split into the components connected by gate to gate nets.
- **`noncritical`.** The seeds are the gates the selector leaves; no halo. Buffers are leaves, so the remap does not undo buffering. After the splice the provider is refreshed and the worst slack before and after is reported.
- **Balanced regions.** A component above `map.region_cost` (the cost of a gate is one plus its pins) is cut by logic level into parts of about that cost. A net between two parts is a leaf of one and an output of the other, with times from the provider. Many small parts keep the threads busy. The default is 20000, not yet measured (the first runs are below).
- **Region read.** One scratch Bit IR per region: an input per leaf net (a tie cell output is a leaf, a constant net is a constant), the logic of each gate from its Liberty function, tagged with the datapath region of the instance, and an output per root net that a pin outside the region or a port reads. The region has its own literal table, sized by the region. A region whose nets cannot be told apart (two nets with one literal, a gate that is a constant) is left as it is, with the warning `SYN0430`.
- **Region cover.** The scratch Bit IR is covered for delay and then for area under the arrival at the leaves and the required time at the outputs from the provider.
- **Splice.** One transaction: the region's instances are deleted, the new gates written with the master pins of the writer and the datapath region of the gate they replace, output nets keep their IDs, the nets of the other replaced roots carry new internal signals before new nets are made, new gates and nets continue the module's names `g<k>` and `n<k>`. Every other instance keeps its ID and name.
- **First runs: region cost and threads (not a measurement of the default).** `cvfpu.full`, sky130, flat netlist of 150,872 cells, `bench corpus synth --buffering delay-map --map-scope noncritical --variant cvfpu.full` (the `map_delay` step as a scoped map over the area netlist; 8 threads against 1 thread back to back; the step times come from the run-time phases of the step). `noncritical` remaps 134,593 gates in 255 regions and makes 161,016. At 1 thread: wall 21.3 s, CPU 21.3 s, peak 503 MiB; the cover is 16.0 s of it (75 %), the rest is the provider (`bounds`, 1.1 s, serial), `region_gates` (0.03 s), `grow` (0.13 s), the reads (0.45 s), the splices (0.51 s) and the region checks (0.60 s). At 8 threads (load average 17.6 when it started): wall 6.0 s, CPU 23.2 s, peak 663 MiB, speed-up 3.6, parallel efficiency 0.49 over the step; the cover takes 2.65 s of wall for 17.4 s of CPU (efficiency 0.82 inside the phase), the serial stages 2.1 s together (`bounds` 0.56, `grow` 0.19, reads 0.49, splices 0.47, checks 0.40), and about 1.2 s of the step is outside the phases (the timer set-up and the commit). The time with one thread busy is 1.1 s inside the phases (18 % of the wall time). `critical` with the default selector picks two regions of 3,974 gates: 3.0 s wall at 1 thread, 1.6 s at 8, nothing to balance. The serial stages are what the step costs beyond the cover; they follow the number of regions, not their size. Region cost 10000, 20000 and 50000 give 316, 255 and 219 regions, a cover wall of 3.4, 3.8 and 3.2 s and a peak of 580, 649 and 777 MiB at 8 threads under a load average of 10 to 40, so the times only say that the three are within the noise of the host; the peak memory rises with the cost. The default stays 20000 until a run on a quiet host, with the same output at 1 and 8 threads checked, backs it. The command fails at the two values on either side: at 5000 the cover of a region has an output with no gate of its own (`SYN0416`), at 100000 the read of a remapped region meets a gate that reads a constant net (`SYN0429`). Both leave the netlist unchanged. What would change it: a measurement on a quiet host at 8 and 16 threads, or a design with larger components.
- **No-op.** A scope without gates changes nothing, keeps the database epoch and says so in the note `SYN0414`.

`map.scope` serves this order: map critical logic for delay, then buffer and size, then remap the non-critical logic for area. The default flow does not run it (see "The default flows map once, for area"). Remapping under required times of only the logic that needs it follows [@mishchenko07b].

### Shared modules

A module that several instances share is timed and remapped once, with the times of its first instance in the timer. Run `design.uniquify` first, or `design.flatten`, to give each instance its own region.

### Boundaries

The timer reads the hierarchy flat. A port of a non-top module gets the arrival or required time of its pin in the flat view, so module boundaries are fixed budgets. Datapath regions are cut points too (see [Logic and datapath by slack](/design/frontend-and-synthesis/timing-driven/logic-and-datapath/)).

### Register builds

Register mapping chooses a build by area and timing. With `objective = delay` or `area_delay` it uses the arrival of each build's data cone from the same model and the provider's required time at the register's data pin (the period minus setup when no entry exists); the rule "smallest area within one level of the fastest" stays, with one level = `D_norm`. With `objective = area` the build choice uses "cut depth times one level", so area mode is unchanged bit for bit.

### K covers per node

Each node and phase keeps up to K non-dominated (arrival, area flow) candidates (`map.covers`, default 1). The list is truncated by arrival spacing, as the area-delay curves of [@chaudhary95] are. A candidate's point for a target arrival takes per leaf the cheapest point that arrives in time. The required-time passes choose among the K. About 64 bytes per extra cover per node and phase.

### Self-check

The read-back runs on every module whose netlist or Bit IR changed since its last passing read-back. A stamp per netlist module (a hash of its instances, masters and connections, and a hash of its Bit IR module) is stored when the read-back passes; a module whose hashes equal the stamp is not checked again. A scoped map reads each region back from the netlist after its splice and compares it with the region before it by simulation on random patterns, before the commit (`SYN0429`). The verdict stays external: the equivalence oracle and OpenSTA.

### Scale

One task per module, results in module order. Pass D, the backward pass and recovery are serial inside a module. Per node the mapper adds about 60 bytes at K = 1: node arrival, load and wire delay while the cuts are enumerated (24), arrival and required time per phase in the cover (32), the root `C_in` (4). The cut arrival sits in the padding of the 48-byte cut.

### Knobs

| Knob | Default | Source |
|---|---|---|
| `map.objective` | `area` until the S1 gate | |
| `map.gain` | 4 | fanout-of-4 [@sutherland99]; measured |
| `map.fanout_term` | on | [@sutherland99; @rezvani03] |
| `map.library_view` | every usable cell | |
| `map.scope` | `all` | |
| `map.critical` | `slack` | [@singh88]; measured |
| `map.critical_slack` | 0 ps | owner decision; X5 measures |
| `map.critical_range` | 0.1 | proposed; X5 measures |
| `map.critical_percent` | 10 | proposed; X5 measures |
| `map.scope_halo` | 1 | [@singh88]; measured |
| `map.region_cost` | 20000 | proposed; first runs in "Scope and splice" |
| `map.covers` | 1 | [@chaudhary95]; measured |
| `map.weights` | measured | [@kudva02] |
| `map.tie_tolerance` | 0 fs | |
| `map.load_rounds` | 0 | [@sutherland99; @rudell89]; X10 measures |
| `map.timer_rounds` | 0 | [@pedram91]; X11 measures |
| `map.relax` | `per_output` | proposed; X9 keeps it, `worst` is the alternative |

## Evidence

- The pass order (delay-optimal cover, required times, area recovery under them) is published for cut-based mapping [@mishchenko07; @mishchenko07b; @chen04] and is the structure the mapper already has: one switch of the ranking and a feasibility filter.
- Delay-optimal covering of a DAG under a load-independent model is optimal under that model [@kukimoto98].
- Gain-based mapping with discrete cell sizes [@hu03] shows the load-independent model holds when sizing follows. On sky130 hd (tt corner), at the fanout-of-4 slew and gains 0.5 to 4.25, the median absolute delay error against NLDM is 2.1 ps for the own-cell plane, 7.9 ps for a family line by least squares and 8.7 ps for the family mean (families grouped by function, pins and cell family stem).
- Integer femtoseconds: `f64` subtraction does not invert addition, so a required time computed from an arrival may reject its own incumbent. 1 fs is far below any library resolution, and `i64` femtoseconds cover 9200 s.
- One load model: corpus FIFOs have one select driving 260 to 2488 loads, and ibex-small's unbuffered area netlist has slews up to 8.8 ns. A single model keeps "outputs stay met" an invariant instead of a recheck.
- Area slot: cut enumeration takes 86 % of map CPU on ibex-small (sky130 hd), so a second enumeration per ranking is too costly; with arrival ranking alone the recovery passes at loose constraints have no area-best cut to choose, and the loose-constraint area gate is at risk.
- Gate-slack selection: an endpoint's fan-in cone takes every side input of its logic, often most of a module; the epsilon network [@singh88] takes only the gates near the worst slack.
- Read-back: 384 of 442 CPU s of `synth.map` on `snitch_cluster.minimal` (sky130 hd) is the read-back, 300 s of it in one 459 k-node module, and the timing flow maps two or three times.
- Area-delay curves per node [@chaudhary95] keep choices that a single cover per node loses; K = 1 is the special case.
- X2, X4, X8 on ibex-small (sky130 hd tt, no wires, `design.uniquify` before the delay map, SDC period P with input and output delay 0.2 P; area in um2, WNS of our timer in `gain` mode). At P = 17.5 ns, the design period, every required time is met and the delay map gives the area cover bit for bit (126136; WNS +3.25 ns). Area-only cover against `delay` at `map.gain` 4: 12 ns 126136 and -1.14 ns against 133612 and +1.27 ns; 10 ns -2.97 ns against 146252 and -0.45 ns; 8 ns -4.97 ns against 153029 and -2.33 ns; 6 ns -6.97 ns against 155900 and -3.98 ns. Gains 3, 5, 6 at 8 ns: 153858 and -2.12 ns, 154238 and -2.13 ns, 154514 and -2.25 ns. `nldm` provider at 8 ns: 151425 and -2.69 ns, 2997 relaxed outputs (2413 in `gain` mode); at 17.5 ns 145698 with 2689 relaxed. Without the fanout term at 8 ns: 146502 and -1.71 ns.
- X9 on ibex-small (same setup as X4 with pin capacitances, `map.gain` 4, one thread; area in um2 and gain-mode WNS), `per_output` against `worst`: 17.5 ns 126354 and +3.32 ns for both; 12 ns 133946 and +1.19 ns against 130411 and +0.37 ns; 10 ns 145571 and +0.12 ns against 131596 and -0.99 ns; 8 ns 152271 and -1.56 ns against 131774 and -2.40 ns; 6 ns 154531 and -3.53 ns against 131918 and -4.22 ns.
- X4 on ibex-small (same setup as X1: arrival ranking with the area slot, `map.gain` 4, one thread; the SDC has `set_load 0.01` (10 fF) on every output; area in um2 and gain-mode WNS), fanout term with pin capacitances, without the fanout term, and with cut points at `C_ref` (the X1 slot column): 17.5 ns 126354 and +3.32 ns, 126309 and +2.96 ns, 126352 and +3.32 ns; 12 ns 133946 and +1.19 ns, 130844 and +1.25 ns, 133429 and +1.46 ns; 10 ns 145571 and +0.12 ns, 140078 and -0.03 ns, 145023 and +0.02 ns; 8 ns 152271 and -1.56 ns, 146265 and -2.08 ns, 151856 and -1.66 ns; 6 ns 154531 and -3.53 ns, 148128 and -4.16 ns, 154192 and -3.72 ns.
- X1 on ibex-small (same setup as X2, `map.gain` 4, one thread; area in um2 and gain-mode WNS). At 17.5 ns: area-ranked cuts 126136 and +3.25 ns (the area cover), arrival only 127064 and +2.80 ns, arrival with the area slot 126352 and +3.32 ns, ranking per node by the first netlist's slack 126136 and +3.25 ns. At 12 ns: 133612 and +1.27 ns, 134273 and +1.32 ns, 133429 and +1.46 ns, 133350 and +1.40 ns. At 10 ns: 146252 and -0.45 ns, 145746 and +0.02 ns, 145023 and +0.02 ns, 145158 and +0.01 ns. At 8 ns: 153029 and -2.33 ns, 152794 and -1.66 ns, 151856 and -1.66 ns, 151888 and -1.66 ns. At 6 ns: 155900 and -3.98 ns, 155138 and -3.72 ns, 154192 and -3.72 ns, 154220 and -3.73 ns.
- Tests: hand-made circuits where pass D must differ from the area cover (a chain against a balanced tree; a high-fanout node with and without the fanout term), with arrivals computed by hand from the lines; an independent forward walk over the emitted gates gives the same arrivals in femtoseconds; after recovery no node's arrival exceeds its required time except relaxed outputs, and dropping the feasibility filter makes a test fail; at infinite required time the delay-ranked recovery equals the area-ranked recovery where the rankings agree; scope `critical` with nothing selected leaves the netlist unchanged; copies of a shared module stay structurally identical after a splice.

## Revisit when

- Another `MatchDelay` (the family line, the sizeless gain from the structural load over the family's input capacitance, load bins) correlates better with slack after sizing on every kit.
- Cover reference counts with a recheck correlate better than the structural load, or the fanout term moves no gate result.
- Arrival ranking alone meets the loose-constraint area gate: the area slot goes.
- Per-slack-class weights, a WNS-relative or percent-of-cells selection, level or pin-capacitance terms, or a tie tolerance above 0 win the frontier: they become the defaults.
- K above 1 does not move the frontier at the named points: K stays 1 and the memory goes.
- Endpoint cones or a full remap win the loose-constraint area at equal delay, or the splice boundaries cost more area than a full remap gains.
- A region-only read-back finds every injected bug that the module read-back finds.
- A corpus design where mapping each copy for its own times wins delay by more than the area it costs.
- Structural choices in the mapper land: cut sources change, the passes do not.
