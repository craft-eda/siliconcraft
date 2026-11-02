---
title: Logic and datapath by slack
description: The move loop, cone replacement moves, recipes by slack class, datapath regions as cut points and reselection as a swap per region.
---

Not built yet. This page states the design the code follows. Logic optimisation of today is on [Logic optimisation](/design/frontend-and-synthesis/logic-optimisation/): one ABC recipe per job, accepted on area.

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

- **Choice.** The flow lowers with the default candidates, maps for area and times the first netlist. `synth.datapath` reads, per region, the arrival at its inputs and the required time at its outputs from the provider. It scores each candidate by the gain model of the mapper on the candidate's Bit IR, without a timer per candidate, and records the choice per region. Candidates are built in memory per region, in parallel, results in region-ID order.
- **Catalogue.** Prefix adders from one parametric generator over levels, fanout and wiring tracks [@harris03], with Brent-Kung [@brentkung82] and Sklansky [@sklansky60] as corners; compressor trees ordered by arrival; final adders matched to the tree's output profile.
- **Cost.** Critical regions (slack below `datapath.critical_slack`) minimise delay, others minimise area [@zimmermann09]; a weighted score in between (`datapath.weights`).
- **Regions are hard cut points.** Logic optimisation jobs do not cross a region boundary, and the mapper treats it as a cut point, until `synth.reselect` replaces the region or an explicit ungroup step removes the tags. A swap stays local and the region's pins stay stable. The area lost at the boundaries is measured per design: area with boundaries against area after ungrouping, at the same delay.
- **Reselection.** `synth.reselect` runs after `opt.size` on critical regions in slack order. Each reselection is a `SwapRegion` move, accepted on worst slack and on area within `datapath.area_budget`. It never lowers the whole design again. Area recovery moves non-critical regions to cheaper candidates the same way.

## Evidence

- Timing optimisation by collapsing and re-decomposing critical cones, judged by a timer, is published [@singh88]; SOP balancing reduces depth of critical cones [@mishchenko11].
- The timer's what-if already evaluates resize and buffer moves on a cone without committing, with a check that the committed result equals the prediction where the cone is whole (see [Incremental timing](/design/timing/incremental-timing/)). A datapath swap is the code `TIM0604` today.
- Choosing datapath architectures by slack regime (delay-optimal where critical, area-optimal elsewhere) is published practice for standard-cell datapath synthesis [@zimmermann09].
- Logic optimisation today takes more than 1800 CPU seconds on 14 of 20 corpus variants in one sweep, so a recipe that runs on all jobs is not affordable; recipe D runs on critical jobs only.

## Revisit when

- The cone check rejects a move kind's prediction often: that kind is evaluated by a full update instead.
- The boundary area loss exceeds what reselection gains: regions are ungrouped after reselection by default.
- Structural choices in the mapper land: a choice-based recipe joins the critical class.
