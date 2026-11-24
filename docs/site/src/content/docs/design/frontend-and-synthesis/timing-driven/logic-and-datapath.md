---
title: Logic and datapath by slack
description: The move loop, cone replacement moves, recipes by slack class, datapath regions as cut points and reselection as a swap per region.
---

Built: the adder selection of [Datapath by slack](#datapath-by-slack) (the first round of `opt.remap_timing`). The rest of the page states the design the code follows. Logic optimisation of today is on [Logic optimisation](/design/frontend-and-synthesis/logic-optimisation/): one ABC recipe per job, accepted on area.

## Decision

### One move loop

Every timing change after the first netlist is a move of `sc-opt`, judged by the timer's what-if (`Timer::evaluate`) on its cone and then committed or rolled back. The move kinds:

| Move | What it changes |
|---|---|
| `Resize` | One cell to another size of its family |
| `BufferTree` | The sinks of one net behind a tree of buffers |
| `ReplaceCone` | A set of netlist gates: take their Bit IR cone, optimise it, map it locally with `map.scope` on the cone, splice the result |
| `SwapRegion` | A datapath region: lower another candidate, map it with `map.scope` on the region, splice it |

A policy proposes moves; the loop evaluates, accepts or rolls back, and commits accepted moves on disjoint cones per round in instance-ID order. The policy of this page (a recipe per job by slack class) is the first one behind the interface. Policies that mix sizing, buffering, logic and datapath moves in one loop use the same interface. This is the timer-driven optimisation of [@singh88] with the greedy accept rule of [@fishburn85]. The timer's what-if takes a cone-replacement source and a datapath source for the last two kinds.

```mermaid
flowchart TD
  pol["Policy: slack classes, recipe per job"] -->|"proposes"| mv["Move: Resize, BufferTree, ReplaceCone, SwapRegion"]
  mv --> ev["Timer::evaluate on the cone"]
  ev -->|"gain"| acc["Accept: commit on disjoint cones"]
  ev -->|"no gain"| rb["Roll back"]
  acc --> pol
  rb --> pol
```

### Logic optimisation by slack class

1. **Slack classes.** With a netlist present, the provider gives the slack of each job's outputs: job outputs are Bit IR literals, and their slack is that of the gate rooted there in the first netlist. A job is critical when its worst output slack is below `logic_opt.critical_slack` (default 10 % of the period of its tightest clock; measured).
2. **Recipes.** Critical jobs run recipe D: SOP balancing [@mishchenko11], then depth-preserving rewriting and balancing [@mishchenko06]. Other jobs keep recipe A. `logic_opt.recipes` gains the value `by_slack`.
3. **Acceptance.** A recipe-D answer becomes a `ReplaceCone` move. It is accepted when the timer's what-if improves the worst slack of the cone and the area grows by at most `logic_opt.delay_area_budget`. ABC does not see input arrival times, so the timer decides, not ABC.
4. **Checks.** Each answer goes through the same structural check as today's ABC answers before it becomes a move.
5. **Own moves.** Arrival-ordered decomposition of collapsed cones and arrival-ordered multiplexer trees [@singh88; @mishchenko11] are `LogicMove` implementations that produce `ReplaceCone` moves.

Only critical jobs get recipe D, so the extra worker time is bounded by the critical share.

### Datapath by slack

- **Adder selection (built).** The first round of `opt.remap_timing` rebuilds every marked adder (an arithmetic region of kind `add`, see [Bit lowering](/design/frontend-and-synthesis/bit-lowering/)) that has a gate of negative slack under the step model. A region is all the gates of the mark, never grown and never cut by cost. It is rebuilt only when its boundary is its roles: each leaf an operand role net (or a constant role), each output a sum or carry-out role net in its own polarity; any other region is left, counted by reason in the step output (`adders.left`). Each candidate of `sc_synth::prefix` (ripple, Brent-Kung [@brentkung82], Sklansky [@sklansky60], Kogge-Stone [@koggestone73]) is built on the leaf literals of the operands (`sc_synth::adders::BitSink`: constants fold, the region tag is kept), bound to the output nets of the region, and covered for delay by the region cover with the region's times (leaf arrivals, output required times and loads from the step's timer). A candidate is priced by the Liberty tables at the real loads of its cells (`TableLine`: the larger of the rising and falling table of an arc at the reference slew of the library and the load of the node, which is the effective capacitance of a lumped net) and by the wire of its span (`SpanWire`): the sum of the bit distances between the two operands of its prefix cells times the bit pitch, shared over the sink pins, with the unit resistance and capacitance of the wire estimate of the flow. The bit pitch is the side of the square that holds the area of one bit of a first cover without wire. The cell line of the step does not price the candidates: it charges no wire and a fanout only above the gain target, so it ranks Sklansky ahead of Brent-Kung from 32 bits on, where the tables and the netlist timer reverse it. The model carries no slews, so a heavily loaded net is priced at the reference slew; `bench arith` reports the agreement with the netlist timer. The region as it is counts as the Brent-Kung adder the lowering builds, priced the same way. The choice is the candidate of least area that meets the required time of every output, else the one with the best worst output slack, ties by area and then by the fixed order of the catalogue; it replaces the region only when it is better by that rule than the region's own cover [@zimmermann09]. The round is then sized and judged like every round of the step (kept only when the worst slack is strictly better). Without a live adder region the step is the critical remap alone. The regions run in parallel by `try_map` and splice in region order, so the netlist is the same at any thread count. Output `adders`: `chosen` (regions rebuilt by candidate), `left` (by reason), `kept`.
- **The isolated bench.** `cargo xtask bench arith` builds each candidate alone for the widths 8, 16, 24, 32, 53 and 64 and five arrival profiles (flat, late MSBs, late LSBs, one late operand, the profile of a column-compression tree), checks it against the sum (every pattern up to 16 input bits, seeded patterns above), covers it with the same region cover and model, and records delay, area, cells, operator levels, AIG levels, the largest fanout and the bit span of the graph. Under the M1 cell line Kogge-Stone has the shortest delay at every width and profile (2.76 ns against 4.86 ns for Brent-Kung at 64 bits, flat), with 1.8 times the area of Brent-Kung; the line charges fanout only above the gain target, so Sklansky's fanout (33 at 64 bits) costs it almost nothing.
- **Catalogue (design).** Prefix adders from one parametric generator over levels, fanout and wiring tracks [@harris03], with Brent-Kung and Sklansky as corners; compressor trees ordered by arrival; final adders matched to the tree's output profile.
- **Cost (design).** Critical regions (slack below `datapath.critical_slack`) minimise delay, others minimise area [@zimmermann09]; a weighted score in between (`datapath.weights`).
- **Regions are hard cut points (design).** Logic optimisation jobs do not cross a region boundary, and the mapper treats it as a cut point, until `synth.reselect` replaces the region or an explicit ungroup step removes the tags. A swap stays local and the region's pins stay stable. The area lost at the boundaries is measured per design: area with boundaries against area after ungrouping, at the same delay.
- **Reselection (design).** `synth.reselect` runs after `opt.size` on critical regions in slack order. Each reselection is a `SwapRegion` move, accepted on worst slack and on area within `datapath.area_budget`. It never lowers the whole design again. Area recovery moves non-critical regions to cheaper candidates the same way.

## Evidence

- Timing optimisation by collapsing and re-decomposing critical cones, judged by a timer, is published [@singh88]; SOP balancing reduces depth of critical cones [@mishchenko11].
- The timer's what-if already evaluates resize and buffer moves on a cone without committing, with a check that the committed result equals the prediction where the cone is whole (see [Incremental timing](/design/timing/incremental-timing/)). A datapath swap is the code `TIM0604` today.
- Choosing datapath architectures by slack regime (delay-optimal where critical, area-optimal elsewhere) is published practice for standard-cell datapath synthesis [@zimmermann09].
- Logic optimisation today takes more than 1800 CPU seconds on 14 of 20 corpus variants in one sweep, so a recipe that runs on all jobs is not affordable; recipe D runs on critical jobs only.

## Revisit when

- The cone check rejects a move kind's prediction often: that kind is evaluated by a full update instead.
- The boundary area loss exceeds what reselection gains: regions are ungrouped after reselection by default.
- Structural choices in the mapper land: a choice-based recipe joins the critical class.
