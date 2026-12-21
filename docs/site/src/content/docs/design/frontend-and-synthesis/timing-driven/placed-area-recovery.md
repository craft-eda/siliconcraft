---
title: Area recovery on the placed netlist
description: The phase recovery of optimize, which takes cells one size down after the setup repair while the design rules hold and every setup endpoint keeps the margin.
---

The setup repair makes cells larger, and it sizes a cell for the path it works on. When it ends, many cells are larger than their paths need: an endpoint that is met has slack to give, and an endpoint that is missed is decided by its worst path, so the cells on its other paths can be smaller. The phase `recovery` of `optimize` (the pass `recover_area`) takes that area back on the placement, with the placed timer as the judge.

## Decision

**On by default.** `opt.recovery.enabled` is on. In the measurement the cell area at the end of the setup steps is lower with the phase in every pair of runs, at met and at missed targets, and the worst slack of a missed point is no worse in the median (see Evidence). The known cost is run time and slack: the setup steps of a missed point take 2.8 to 3.6 times as long in the median, and a design that meets its timing gives its slack above `opt.repair_timing.setup_margin` away for area. That cost is accepted for the area. A flow that wants to keep slack raises the margin. With the knob off, the result of `optimize` is the one without the phase.

**Where it runs.** It is the last phase of the preset of every stage of `optimize` unless `opt.recovery.enabled` is off, and it runs when `phases` names it. It runs after `setup`, `restructure` and `hold`, so it reads the timing they leave. A design with no timed setup endpoint is left as it is (`OPT0178`). A smaller cell stays at the place of the cell it replaces.

**A pass.** The published basis is the greedy sizing step of TILOS [@fishburn85] run downwards: where the slack allows, a cell takes a smaller size. The recovery step of the published resizer walks the drivers with slack one size down in the same way [@openroad-rsz-source], and an area recovery under required times is the last step of a delay-optimal mapping [@chen04].

```mermaid
flowchart TD
  cand["Candidates: cells above the least area of their family"] --> rules["Design-rule trial of each step, in parallel"]
  rules --> fit["Fit rule on the placed timer, in topological order, with a shared slack budget"]
  fit --> commit["One commit and one timer sync for the accepted steps"]
  commit --> keep{"Timer no worse, no new rule violation, no hold harm?"}
  keep -->|yes| next["Keep, next pass"]
  keep -->|no| halves["Take the part back, try its two halves"]
  halves --> commit
```

1. **Candidates.** A candidate is a library cell whose size family has a member of smaller area in its own Vt class. A buffer or an inverter stays within its Liberty `cell_footprint`. A cell at the least area of its family is never a candidate, so the work of a pass follows the cells that were sized up, not the design.
2. **One size step per cell per pass.** A candidate takes the next smaller member of its family, never the smallest at once. The load a cell presents and the slew it gives both change with its size, so the neighbours of a cell are judged again after each step.
3. **Design-rule trial.** A step is refused when the smaller cell breaks a capacitance, transition or fanout limit on one of its output nets, or the transition limit of one of its input pins. The trial is the one the design-rule repair makes for a resized driver.
4. **Fit rule.** The placed timer evaluates the cone of the step without a commit, with the wires of the committed placement. Every setup endpoint the cone reaches must stay at or above `opt.repair_timing.setup_margin`, and an endpoint that is below the margin must get no worse. The steps of a pass share a slack budget: the loss a step causes at an endpoint is charged to that endpoint, and a later step is judged with the losses of the steps accepted before it. Only a loss is charged; a gain on one path is no slack for another. The steps are judged in topological order.
5. **One commit and one sync.** The accepted steps of a pass are one transaction and one update of the timer.
6. **Keep rule.** The timer after the sync is compared with the timer before the pass. The pass is kept when the worst setup slack is at or above the smaller of its value before and the margin, the total slack below the margin and the number of endpoints below it are no worse, the nets around the changed cells break no design rule that held before, and the hold guard finds no harm. The design rules are compared violation by violation, not by their number, so a new violation cannot hide behind one that the pass cleared.
7. **Bisection of a worse part.** A part that the keep rule refuses is taken back and tried again as two halves, the first half first, down to one step. A single step that is worse is left out of the later passes (`OPT0176`).

**Why the bisection exists.** The fit rule reads one step at a time on the timer before the pass, and the slack of an endpoint is that of its worst path. Two steps that each slow another path of one endpoint change nothing alone and are worse together. Only the timer after the commit sees such a set. Taking the whole pass back for it would lose every step of the pass; the bisection keeps every step that is not part of such a set, at a cost of at most two tries for each step.

**Settled steps.** A step that the fit rule refuses on its own, without the budget, or that the timer judges worse alone after its commit, is settled. It is judged again only after a cell next to its cell changed: a driver of one of its input nets or a load of one of its nets. A pass so judges what the pass before it may have changed and not every candidate again. A step refused only for the budget is not settled, because the next pass starts with an empty budget.

**Hold guard.** A smaller cell is slower, so its own delay never lowers a hold slack, but its smaller input pins speed up the stage in front of it. The cone evaluation gives the setup side only, so hold is read on the timer after the sync: a hold endpoint below zero that is below its slack at the start of the phase by more than `opt.repair_timing.ripple_ps` takes the part back. The floor is that of the start of the phase and not of the last kept part, so the ripple is allowed once. The guard is the one of the hold repair.

**What is never sized.** A cell with a fixed place, a cell the hold repair inserted, a cell with a pin on the clock network, and a cell `set_dont_touch` marks (`OPT0090`). Every sequential cell has its clock pin on the clock network, so sequential cells keep their size. A cell never changes its Vt class.

**Stop rule.** The passes end when one accepts no step, or after `opt.recovery.max_passes` passes (`OPT0175` when the last pass still took cells). A pass takes each cell at most one size down, so the limit also bounds how many sizes a cell goes down. `OPT0174` is the summary of the phase.

**Reuse.** The fit rule and the slack budget are those of the area recovery of the stage `remap` of `synthesize` (see [Mapping with timing](/design/frontend-and-synthesis/timing-driven/mapping-with-timing/)): one function judges a downsize on the gain timer of synthesis and on the placed timer, and only the floor differs (zero there, the setup margin here). The design-rule trial is that of the design-rule repair, the hold guard that of the hold repair, and the timer is the one the setup repair leaves in the session, so the phases share it.

**Check.** A resize keeps the function of a cell. With `run.self_check` each commit of the phase is checked independently (`OPT0004`).

**Parallel and serial.** The scan for the candidates and the design-rule trials run in parallel, one slot per input, in input order. The fit rule is serial: the cone evaluation needs the timer alone, and the budget makes the answer of a step depend on the steps accepted before it. Its work is the candidates times the cone of a step, so this serial part is the cost of the phase (see Revisit when). The update of the timer after a commit is the parallel update of the timer. The result is the same at any thread count.

**Memory.** The phase holds the candidate list, the budget (one entry per endpoint that a cone of the pass reached) and the nets around the steps of a part. No array is sized by the design. The journal of the database grows with the commits, as for every other phase.

## Evidence

The rules are pass cases under `crates/sc-opt/tests/passes/recover_area/`, each with the fault that makes it fail: a cell with slack that goes one size down in a pass, the pass limit, a fixed cell, a cell on the clock network and a marked cell that keep their size, a step refused for a design rule, a step refused for the slack of an endpoint, an endpoint held to the setup margin, the steps of a pass that share the slack of their endpoint in topological order, a part that harms a hold endpoint and is taken back and tried again in halves, a settled step that is not judged again until a cell next to it changes, the end of the passes and a design with no timed endpoint. `tests/it/recover_threads.rs` compares a run at one and at eight threads.

**Measured, the phase off against on.** `cargo xtask bench corpus pnr --kit K --variant ibex.minimal --period-ps P --stop-after legalize_new --timing-steps timing_gp,timing_legal --threads 16`, from RTL, on two targets of `ibex.minimal` on ASAP7 and on sky130, one that is met and one that is missed. Each point runs five times, at the period and at the period plus and minus 0.5 % and 1 %, inputs that should change the result little. The two arms are one binary and one flow: the arm on has `--set opt.recovery.enabled=true`, the arm off does not have the phase. The two arms of a period ran back to back on one host. The phase `restructure` runs in both arms, in a build whose rounds have no second design-rule repair. The build of the measurement compares the design rules of a part by their number and takes the hold floor from the last kept part; the two builds differ only for a part that clears one violation and makes another, and for a hold endpoint below zero that moves over several parts. The figures are the median and the range of the five runs, read at the end of the step `timing_legal`: the cell area, the worst setup slack, the wall time of the two setup steps together and the peak memory of the run. The area of the arm off is the area before the recovery of `timing_gp` of the arm on, which is the same flow up to there, plus the area change of its own `timing_legal`. The design-rule step between the two setup steps changed one to four cells in eleven runs of the arm off, and that area is not counted.

| kit, target ps | phase | cell area um2 | worst slack ps | setup steps wall s | peak memory MiB |
|---|---|---|---|---|---|
| ASAP7, 2000 | off | 1744.3 (1721.7 to 1745.5) | 14.5 (1.9 to 42.5) | 1.3 (1.2 to 1.3) | 627 (626 to 629) |
| ASAP7, 2000 | on | 1736.6 (1717.9 to 1736.6) | 3.7 (0.7 to 12.0) | 21.7 (12.0 to 29.3) | 628 (627 to 630) |
| ASAP7, 1000 | off | 1982.9 (1856.8 to 2017.0) | -376.9 (-443.6 to -346.8) | 79.8 (44.4 to 97.7) | 3198 (1819 to 3450) |
| ASAP7, 1000 | on | 1967.4 (1845.1 to 2007.7) | -373.6 (-444.8 to -342.2) | 294.4 (217.0 to 333.3) | 3208 (1820 to 3506) |
| sky130, 13000 | off | 103734.5 (103641.9 to 103828.3) | 983.0 (872.3 to 1111.9) | 0.6 (0.6 to 0.6) | 477 (474 to 478) |
| sky130, 13000 | on | 103489.3 (103406.7 to 103551.8) | 47.9 (38.6 to 152.3) | 2.0 (1.7 to 2.2) | 477 (469 to 478) |
| sky130, 8000 | off | 120431.8 (119014.1 to 123682.4) | -5.6 (-56.4 to 0.8) | 25.9 (17.6 to 164.7) | 1679 (1641 to 4655) |
| sky130, 8000 | on | 118578.7 (117168.6 to 119444.6) | -4.6 (-16.4 to 0.1) | 85.4 (64.0 to 202.3) | 1718 (1648 to 4735) |

Paired, the arm on against the arm off of the same period, median and range of the five pairs:

| kit, target ps | cell area, on less off, % | worst slack, on less off, ps | setup steps wall, on over off |
|---|---|---|---|
| ASAP7, 2000 | -0.44 (-0.51 to -0.22) | -4.6 (-38.3 to -0.1) | 18.1 (9.2 to 22.5) |
| ASAP7, 1000 | -0.76 (-0.79 to -0.46) | +3.4 (-5.2 to +6.5) | 3.6 (3.4 to 4.9) |
| sky130, 13000 | -0.25 (-0.27 to -0.20) | -944.4 (-1064.0 to -784.6) | 3.3 (2.8 to 3.7) |
| sky130, 8000 | -1.72 (-3.43 to -1.54) | +1.0 (-0.7 to +40.0) | 2.8 (1.2 to 3.6) |

- **Area.** The cell area is lower with the phase in each of the twenty pairs, by 0.25 to 1.72 % in the medians. The gain is largest where the setup repair worked hardest.
- **Met points.** Both met points are met in all ten runs with the phase. The phase spends the slack above the margin: the worst slack falls from 14.5 to 3.7 ps on ASAP7 and from 983.0 to 47.9 ps on sky130, with the margin at its default of 0 ps.
- **Missed points.** The worst slack is better with the phase in the median of the pairs at both missed points, by 3.4 ps and 1.0 ps, and the worst pair loses 5.2 ps on ASAP7, where the arm off has a range of 97 ps.
- **Run time.** At the missed points the two setup steps take 2.8 and 3.6 times as long in the median of the pairs. At the met points the steps are short without the phase, so the ratio is high and the absolute cost is the figure that counts: about 20 s more on ASAP7 at 2000 ps and 1.4 s more on sky130 at 13000 ps.
- **Memory.** The peak memory of the run is the same within 2.3 % in the medians.
- **Synthesis.** The netlist after `synthesize` is the same in both arms of every pair: the phase runs in `optimize` only.

## Revisit when

The phase stays on while, on the measurement above, the cell area is lower with it at every point, a met point stays met, and the worst slack of a missed point is no worse in the median. A design class where one of these fails turns it off for that class or by default.

The known costs are the open items:

- **The cost of the judge.** About half of the run time of the phase is the cone evaluation of single steps, and the rest is the commits and timer updates of the bisection. A judge that costs less per step changes the decision on the serial part: a step whose cell is on the worst path of an endpoint at its floor could be refused without an evaluation, and only cells with slack through them could be judged.
- **A larger step.** A cell goes one size down per pass, so a cell far above its least size needs many passes, and `opt.recovery.max_passes` can end the passes while cells still go down. A step of more than one size per pass, where the slack is large, takes the same area in fewer passes.
- **Slack given away.** A met design ends near the margin. A flow whose later steps need the slack back (legalisation, the clock tree, routing) sets `opt.repair_timing.setup_margin`; a measured loss at the end of such a flow would move the default of the margin, not of the phase.
- **Sequential cells and Vt classes.** Sequential cells are never sized and no cell changes its Vt class, so the phase recovers no leakage by a swap to a higher Vt. Both need their own judge: a sequential cell changes the clock network and its own setup and hold checks, and a Vt swap needs a leakage figure.

## Extension points

| Point | Interface | Other published strategies it leaves open |
|---|---|---|
| The judge of a step | `sc_opt::remap::downsize_judged_on` on a `FitTimer` | A routed timer, a timer with a clock tree, a slack-per-path filter in front of the evaluation |
| The next cell of a step | `next_smaller` on the size family and the Vt class | A swap to a higher Vt class, a step of several sizes |
| The order of the steps | the topological order of the candidates | An order by area gained per slack spent |
