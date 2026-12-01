---
title: Logic and datapath by slack
description: The move loop, cone replacement moves, recipes by slack class, datapath regions as cut points and reselection as a swap per region.
---

Built: the adder choice of [Datapath by slack](#datapath-by-slack) (`datapath` stage, before the map). The rest of the page states the design the code follows. Logic optimisation of today is on [Logic optimisation](/design/frontend-and-synthesis/logic-optimisation/): one ABC recipe per job, accepted on area.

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

1. **Slack classes.** With a netlist present, `sc_timing::Timing` gives the slack of each job's outputs: job outputs are Bit IR literals, and their slack is that of the gate rooted there in the first netlist. A job is critical when its worst output slack is below `logic_opt.critical_slack` (default 10 % of the period of its tightest clock; measured).
2. **Recipes.** Critical jobs run recipe D: SOP balancing [@mishchenko11], then depth-preserving rewriting and balancing [@mishchenko06]. Other jobs keep recipe A. `logic_opt.recipes` gains the value `by_slack`.
3. **Acceptance.** A recipe-D answer becomes a `ReplaceCone` move. It is accepted when the timer's what-if improves the worst slack of the cone and the area grows by at most `logic_opt.delay_area_budget`. ABC does not see input arrival times, so the timer decides, not ABC.
4. **Checks.** Each answer goes through the same structural check as today's ABC answers before it becomes a move.
5. **Own moves.** Arrival-ordered decomposition of collapsed cones and arrival-ordered multiplexer trees [@singh88; @mishchenko11] are `LogicMove` implementations that produce `ReplaceCone` moves.

Only critical jobs get recipe D, so the extra worker time is bounded by the critical share.

### Datapath by slack

- **Adder choice (built).** `datapath` stage chooses the prefix architecture of every adder region of the flat Bit IR before `map` stage (after `io.read_sdc`, so the constraints are there). A region is an arithmetic region of kind `add` (see [Bit lowering](/design/frontend-and-synthesis/bit-lowering/); the final adder of a counter tree is one), whole, never grown or cut. Its boundary is checked before any change: every gate of the region reads only gates of the region, operand role nodes or constants, and the logic outside reads only its sum and carry-out role nodes; a region that fails is left as lowered and counted by reason (`SYN1402`). The estimate is a trial map of the whole Bit IR with the area-flow pass only (`MapOpts::exact_passes = 0`: no exact pass, no self-check), written into a fork of the database and timed with the step model of the flow (the step model M1, the one of `opt.remap_timing`: the delay of each arc at its gain, an ideal buffer tree on a net above the gain target; no wire, the SDC of the design; the regime fixes `timing.delay_calc` at gain, `timing.wire` at none and `timing.buffered` at off, so `timing.buffered` no longer applies to the choice, and a value given for one of them is the note `APP1439`). The tables at the real loads of that netlist read the late paths 2 to 16 ns too slow, because the netlist has no buffer trees and no sizing yet; the model of the flow reads them within about 1 ns of the netlist after the timing remap. From it each region reads the arrival at its operand role nets and the required time and load at its result role nets (the role signals are demands of the cover, so they are nets, and a region's cells are the cells that carry its tag). A trial map is used and not a level count because the rule needs absolute slack in the units of the ranking: a level count puts the arrivals late and the required times early, so almost every constrained region would take the fastest candidate. Each candidate of `AdderArch::datapath_candidates` (the Pareto set of the catalogue of Harris [@harris03] without the ripple adder, by the four costs of its prefix graph, at most `datapath.max_candidates` of them, Brent-Kung [@brentkung82] always in) is built alone, mapped as `map` stage maps and timed by the netlist timer at those times (`sc_opt::datapath::truth`: the leaves behind the smallest inverter, the outputs at the required times and loads of the estimate). The cell line of the mapper does not rank them: it charges no wire and a fanout only above the gain target, so it ranks Sklansky ahead of Brent-Kung from 32 bits on, where the tables and the netlist timer reverse it, while the ground truth agrees with the timer on every case of `bench arith`. The region takes the candidate of least area that meets the required time of every output, else the one with the best worst slack, ties by area and then by the order of the catalogue [@zimmermann09]; a region with no constraint takes the smallest. The regions are chosen against times that assume the others stay as they are, so a second trial map on the Bit IR with the choices made judges them: a region that moved to a prefix graph with more levels than the one it had and then has negative slack at a result net goes back (one round, one comparison per region). The regions that change are rebuilt in one batch: the new adders are built in the Bit IR with the region tag, each is compared with the region it replaces by simulation on the operand role nodes as shared free inputs (corner patterns of an adder and random rows; a difference is `SYN1401`), one use index, one replacement of the readers and one removal of the old gates follow, and the role literals follow their replacements. The record of the region keeps the choice (`ArithRecord::arch`, in the checkpoint and in the copies of `lower` stage), and a second run starts from it. The candidates of all regions are one list of tasks by cost, the trial map and the timer are parallel as in `map` stage, and the reads of the times are one serial call for each region sized by its gates. Output: `chosen`, `kept`, `undone`, `timed`, `skipped` by reason and `by_family`. Marked adders are never rewritten by `logic_opt` stage (no job of a marked region runs), so the choice reaches the map as it was made.
- **No ripple adder in the choice (data).** `datapath` stage does not offer the ripple adder: the candidate list is thinned over the whole catalogue as before and the ripple entry is dropped after it, with no refill and no new spacing, so every other candidate is the one it was (thinning again over the catalogue without ripple moves the evenly spaced picks and drops the Han-Carlson adder `tax_l1_f0` from the lists of the 48 and 77 bit regions of `cvfpu.fp32_fma`, which costs area after placement). The ripple graph stays in the catalogue, in `bench arith` and in `datapath.force`. Measured on the dense target lists (hypervolume of the placed front against the stored grades of the control, sky130): `ibex.minimal` +5.63 %, `cvfpu.fp32_fma` -0.73 % (the targets 14509 and 16121 ps are unchanged, 17089 ps costs 740 um2 and 25.7 ps, 18056 ps saves 305 um2, 19023 ps gains 31 ps for 34 um2), `serial_link.default` unchanged (it has no ripple pick). It would come back if a measurement after placement shows a gain for ripple picks on the dense lists.
- **Regret of the architectures (data).** The regret of a candidate in one case (a width, an arrival profile and a required time) is the area it has in excess of the smallest candidate that meets the time, as a fraction of that area; a candidate that misses the time counts its delay overshoot as a fraction of the time, and when no candidate meets it the excess over the best delay. The cases are the five profiles of `bench arith` at required times from 0.8 to 2.0 times the best delay of the profile in steps of 0.1, with the delay and area of the ground truth of the selection over every candidate of the catalogue. The worst regret over the cases is that of the candidate. The candidate of least worst regret per width, with the worst regret of Brent-Kung and of ripple:

| Width | Least regret | Its worst regret | Brent-Kung | Ripple |
|---|---|---|---|---|
| 8 | Sklansky | 11.3 % | 38.1 % | 186 % |
| 16 | Han-Carlson | 15.7 % | 32.9 % | 367 % |
| 24 | Han-Carlson | 22.6 % | 45.3 % | 566 % |
| 32 | Han-Carlson | 21.0 % | 47.6 % | 630 % |
| 53 | Han-Carlson | 32.8 % | 43.4 % | 1011 % |
| 64 | sparse 4 | 18.3 % | 49.9 % | 1198 % |

  At 16 bits a Knowles point ties with Han-Carlson. Lowering does not build these as its default: on `cvfpu.fp32_fma` they cost 1.5 to 9.5 percent area against Brent-Kung for no gain in the achieved period, because most regions have slack.
- **The isolated bench.** `cargo xtask bench arith` builds each candidate alone for the widths 8, 16, 24, 32, 53 and 64 and five arrival profiles (flat, late MSBs, late LSBs, one late operand, the profile of a column-compression tree), checks it against the sum (every pattern up to 16 input bits, seeded patterns above), covers it with the same region cover and model, and records delay, area, cells, operator levels, AIG levels, the largest fanout and the bit span of the graph, and two depth columns of the prefix graph: its size `s` and depth `d` against Snir's bound `s + d >= 2n - 2` for a prefix circuit on `n` inputs [@snir86] (column `snir`, the excess of `s + d` over the bound, 0 for the ripple graph) and against `ceil(log2 n)` (column `dlog`, 0 for Sklansky and Kogge-Stone). Under the M1 cell line Kogge-Stone [@koggestone73] has the shortest delay at every width and profile (2.76 ns against 4.86 ns for Brent-Kung at 64 bits, flat), with 1.8 times the area of Brent-Kung; the line charges fanout only above the gain target, so Sklansky's fanout (33 at 64 bits) costs it almost nothing.
- **Catalogue (design).** Prefix adders from one parametric generator over levels, fanout and wiring tracks [@harris03], with Brent-Kung and Sklansky as corners; compressor trees ordered by arrival; final adders matched to the tree's output profile.
- **Cost (design).** Critical regions (slack below `datapath.critical_slack`) minimise delay, others minimise area [@zimmermann09]; a weighted score in between (`datapath.weights`).
- **Regions are hard cut points (design).** Logic optimisation jobs do not cross a region boundary, and the mapper treats it as a cut point, until a reselection replaces the region or an explicit ungroup step removes the tags. A swap stays local and the region's pins stay stable. The area lost at the boundaries is measured per design: area with boundaries against area after ungrouping, at the same delay.
- **Reselection (design).** Reselection runs after sizing on critical regions in slack order, as a move of the timing loop and not as a command of its own. Each reselection is a `SwapRegion` move, accepted on worst slack and on area within `datapath.area_budget`. It never lowers the whole design again. Area recovery moves non-critical regions to cheaper candidates the same way.

## Evidence

- Timing optimisation by collapsing and re-decomposing critical cones, judged by a timer, is published [@singh88]; SOP balancing reduces depth of critical cones [@mishchenko11].
- The timer's what-if already evaluates resize and buffer moves on a cone without committing, with a check that the committed result equals the prediction where the cone is whole (see [Incremental timing](/design/timing/incremental-timing/)). A datapath swap is the code `TIM0604` today.
- Choosing datapath architectures by slack regime (delay-optimal where critical, area-optimal elsewhere) is published practice for standard-cell datapath synthesis [@zimmermann09].
- Logic optimisation today takes more than 1800 CPU seconds on 14 of 20 corpus variants in one sweep, so a recipe that runs on all jobs is not affordable; recipe D runs on critical jobs only.

## Revisit when

- The cone check rejects a move kind's prediction often: that kind is evaluated by a full update instead.
- The boundary area loss exceeds what reselection gains: regions are ungrouped after reselection by default.
- Structural choices in the mapper land: a choice-based recipe joins the critical class.
