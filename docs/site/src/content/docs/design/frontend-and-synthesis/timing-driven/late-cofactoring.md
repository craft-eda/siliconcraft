---
title: Late cofactoring before the map
description: The pass late_cofactor of the stage logic_opt, which cofactors the roots that miss their required time in a trial map on their late signal before the map.
---

The pass `late_cofactor` is the last entry of the pipeline of the stage `logic_opt` (`sc_opt::late_cofactor::LateCofactor`, its body `sc_logic::late_cofactor`). It is off by default (`logic_opt.late_cofactor`).

## Decision

A late signal that enters the cone of a root deep keeps every gate between them above it. The generalised select transform [@berman90] moves it to the top: `f = x ? f|x=1 : f|x=0`, both cofactors are built from the other signals and one select at the root reads `x`, so the late signal is two gates below the root whatever its depth. The window between the late signal and its root, the cofactors with the constants propagated and the select at the top are those of Mishchenko, Brayton and Jang [@mishchenko10] (`sc_logic::cofactor`).

**Roots from a trial map.** The pass maps the Bit IR as it finds it once (the area cover, then the timing remap of the flow) into a fork of the database and times it with the step model and the constraints of the design: the trial of the stage `datapath`, one shared module (`sc_opt::trial_map`). A root is a node that an output slot reads (a register data pin, a port, a cell or instance pin) whose net misses its required time in the trial by at least `logic_opt.late_cofactor_min_miss` gate units (2 by default). The gate unit is the one of the arrival-driven forms of the remap (`sc_synth::Decompose::of`: the delay of the smallest usable 2-input AND cell, else the inverter, at the reference load of the step model). A root that misses by less is within reach of the sizing and the placed optimisation, and a select there costs area for a gain those steps find anyway. With no root in any module (a design that meets its constraints or is within that reach of them, or no clock) the pass opens no session and the Bit IR is bit for bit the one without the pass (note `SYN0931`); with no gate unit it does nothing either (`SYN0933`).

**Arrivals are unit levels.** The arrivals that choose the late signal of a root are the unit levels of the Bit IR: every cut point (an input, a register or a cell output) at 0, a gate one unit above its latest fanin (`logic_opt.late_cofactor_unit_levels`, on by default). The trial says which roots fail; the depth says which signal to move. With the knob off, a node whose literal or complement has a net in the trial takes the arrival of that net in gate units when the net still names its signal: the node is a cut point or the cells of its gates are still in the timed design. The timing remap of the trial replaces the cells of its regions and reuses their inner nets for other signals, so the net of an inner literal of a remapped region is not its signal; with units or copies the instances are those of another design and only the cut points are read. A node without an arrival is one unit above its latest fanin. The cover that the trial times is not the cover that the stage `map` makes after the pass, so the arrivals of its inner nets rank the signals of a cone worse than the depth does (Evidence).

**The trial of a root.** The cone below a root (at most `logic_opt.late_cofactor_depth` levels, at most eight times `logic_opt.late_cofactor_window` gates) is copied into a scratch session of its own with the arrivals of its leaves as levels; inside it the levels are unit levels from those arrivals. Of at most `logic_opt.late_cofactor_candidates` signals on its critical paths, the one whose select gives the earliest root wins (ties: fewer gates, then the lower node). The gain of a trial is its level gain times the gate unit, at most the negative slack of its root: a root cannot gain more than it misses.

**Rank and budget.** The trials with a level gain of at least `logic_opt.late_cofactor_min_gain` (in gate units) are ranked by gain per gate made, ties by output slot, and committed in that order until `logic_opt.late_cofactor_budget_pct` percent of the AND gates of the module are made (20 by default). A commit tries the root again on the session as it is and makes the result by the hashed creation, so a cofactor that a root committed before already made is found and costs nothing: two roots cofactored on the same signal share their cofactors, and the budget is charged the gates made. A root whose commit does not keep the gain is left (counted as lost).

**Rounds.** At most `logic_opt.late_cofactor_rounds` rounds; a round ends the pass when it replaces no root. A later round reads the levels the replacements left: the session updates the readers of a replaced root by unit delay over the changed cones. There is no second trial map: it costs as much as the first (a map and the timing remap of the whole design).

**No cleanup.** The cofactors are built as the balancing builds AND supergates (the two earliest leaves first), so they are balanced already. A `balance` or `rewrite` limited to the touched cones has no entry point in `sc-logic` (both run on the whole session), and a whole-design pass after it is not added.

**Check.** The output comparison by simulation of the commands of the script (`CompactionRefinement`) under `run.self_check`; when the pass changes nothing, the same comparison with the nodes paired by id. `synth.check` decides equivalence.

**Parallel.** The trial map and its timer are those of the stage `datapath`. The trials of a round read the session only and run in parallel, one task per root (`try_map_costed`, costed by the level of the root, which grows with its cone); a task keeps only the counts of its trial. The output is the same at any thread count (`tests/it/late_cofactor_threads.rs`).

**Serial parts.** The commit goes through the ranked roots in order and tries each again on the session as the commits before it left it. It is inherently ordered: the table of the session is shared and a root shares the cofactors of the roots before it. It costs one trial for each ranked root of a round, also for a root the budget then leaves out, because a root that shares its cofactors can still fit. The walk that settles the arrivals is one pass over the cones of the roots, and the count of the AND gates and the table of arrivals are one pass over the nodes of a module each.

**Memory.** One netlist in a fork and its timer while the trial is timed, dropped before the body runs; then the threads times one scratch session: a cone of at most eight times the window, and the cofactors of at most `logic_opt.late_cofactor_candidates` candidates of two windows each until the trial ends.

```mermaid
flowchart TD
  bit["Bit IR after the last balance"] --> trial["trial map, timing remap, step model"]
  trial --> times["roots that miss by the least miss or more"]
  times -->|"no root"| same["Bit IR unchanged, SYN0931"]
  times --> tr["trials in parallel: cone to a scratch session, unit levels, cofactor_in"]
  tr --> rank["gain = min(level gain x unit, -slack), per gate"]
  rank --> commit["commit in rank order within the budget, shared cofactors"]
  commit --> round{"replaced a root and rounds left?"}
  round -->|"yes"| tr
  round -->|"no"| out["Bit IR to clock_gating, datapath, map"]
```

## Evidence

All measurements are the benchmark flow `bench corpus pnr` up to the legal placement with the two placed timing steps, 16 threads, at five clock periods for each point (the target and 0.5 % and 1 % to each side), the arms of one period back to back on one host. "Achieved" is the period less the worst slack after the timing step on the legal placement, the median of the five periods; "better" counts the periods at which the arm is below the arm without the pass. Area is the cell area after that step. `synth.check` proved every output in every run.

**The default selection.** Unit levels, a least miss of 2 gate units, a budget of 20 %, 2 rounds, against the flow without the pass. Wall time is that of the whole flow and peak memory the largest step of the flow, both medians.

| point | achieved off (range) | achieved on (range) | better | area | wall time | peak memory |
|---|---|---|---|---|---|---|
| cv32e40p.default ASAP7 1000 ps | 1144.5 (1129.3 to 1169.8) | 1124.4 (1116.9 to 1138.2) | 4 of 5 | +2.5 % | +10 % | 2.6 to 2.5 GiB |
| ibex.minimal ASAP7 700 ps | 1266.1 (1251.8 to 1272.6) | 1241.9 (1237.5 to 1250.0) | 5 of 5 | +5.0 % | +37 % | 2.2 to 4.0 GiB |
| ibex.minimal ASAP7 1000 ps | 1291.6 (1247.3 to 1297.6) | 1265.0 (1242.5 to 1274.8) | 4 of 5 | +3.3 % | +15 % | 2.9 to 3.0 GiB |
| ibex.minimal ASAP7 1600 ps | met | met, the same netlist | | 0 | +5 % | 0.6 to 0.6 GiB |
| ibex.minimal sky130 8000 ps | 8001.4 (7935.0 to 8080.0) | 8000.0 (7920.0 to 8080.0) | 2 of 5, 3 equal | -0.9 % | -8 % | 1.1 to 0.7 GiB |

At the point that meets its period no root misses by the least miss, the netlist is the one without the pass and the 5 % are the trial map. At the three points that miss, the median is below the range of the flow without the pass at ibex 700 ps and inside it at the two others.

**The budget.** The same selection at 10 % and 5 % of the AND gates, achieved period (periods better of five) and area against the flow without the pass:

| point | off | 20 % | 10 % | 5 % |
|---|---|---|---|---|
| cv32e40p.default ASAP7 1000 ps | 1144.5 | 1124.4 (4), +2.5 % | 1124.4 (4), +2.5 % | 1148.9 (2), +0.3 % |
| ibex.minimal ASAP7 700 ps | 1266.1 | 1241.9 (5), +5.0 % | 1276.7 (1), +0.7 % | 1302.4 (0), +4.5 % |
| ibex.minimal ASAP7 1000 ps | 1291.6 | 1265.0 (4), +3.3 % | 1235.2 (4), +0.0 % | 1261.9 (4), +0.2 % |

A smaller budget does not trade gain for run time evenly: at ibex 700 ps the flow with 10 % or 5 % ends with a longer period than the flow without the pass. At cv32e40p the pass uses less than 10 %, so the two columns are one netlist. The wall time of the flow at 10 % and 5 % is within its spread of the flow without the pass at all three points (-13 % to +5 % by the medians). 20 % is the default because it is the only one of the three that is better at every point that misses.

**Arrivals from the trial map.** The default selection with `logic_opt.late_cofactor_unit_levels` off (budget 20 %, least miss 2):

| point | off | unit levels | arrivals of the trial |
|---|---|---|---|
| cv32e40p.default ASAP7 1000 ps | 1144.5 | 1124.4 (4 of 5 better) | 1182.0 (0 of 5 better) |
| ibex.minimal ASAP7 700 ps | 1266.1 | 1241.9 (5 of 5) | 1307.6 (1 of 5) |
| ibex.minimal ASAP7 1000 ps | 1291.6 | 1265.0 (4 of 5) | 1284.0 (3 of 5) |

**Roots by unit level.** An earlier form took the roots within a share of the worst unit level and not by slack. With a share of 0.05 and a budget of 5 % it grew the area of ibex.minimal ASAP7 1600 ps, which meets its period, by 2.7 %, and with a share of 0.30 and 60 % by 9.3 %. Roots by the slack of a trial map leave that point as it is.

### Run time and memory

The step `logic_opt` alone, the pass off and on, at 1 and 16 threads on one host (load average 12 to 16 on 16 cores of the job), median of three runs. "One thread" is the wall time with one thread busy.

| point | threads | step off: wall, CPU | step on: wall, CPU | trial: wall, CPU, one thread | body: wall, CPU, one thread | peak memory of the step off, on |
|---|---|---|---|---|---|---|
| ibex.minimal ASAP7 700 ps | 1 | 2.3 s, 2.3 s | 8.3 s, 8.3 s | 5.70 s, 5.71 s, 5.70 s | 0.39 s, 0.39 s, 0.39 s | 513, 513 MiB |
| ibex.minimal ASAP7 700 ps | 16 | 2.3 s, 7.5 s | 8.1 s, 17.0 s | 5.37 s, 9.29 s, 4.75 s | 0.13 s, 0.40 s, 0.10 s | 513, 513 MiB |
| cv32e40p.default ASAP7 1000 ps | 1 | 2.8 s, 2.8 s | 15.5 s, 15.5 s | 12.39 s, 12.45 s, 12.38 s | 0.34 s, 0.34 s, 0.34 s | 513, 513 MiB |
| cv32e40p.default ASAP7 1000 ps | 16 | 2.9 s, 9.7 s | 14.0 s, 28.8 s | 10.14 s, 19.13 s, 7.06 s | 0.15 s, 0.37 s, 0.10 s | 513, 556 MiB |

- The pass adds 6 s to the flow of ibex and 11 s to that of cv32e40p, and almost all of it is the trial map: its timing remap has one thread busy for 88 % and 70 % of its wall time at 16 threads (parallel efficiency 0.11 and 0.12), the phases `cover` and `recover` of the remap of the stage `datapath`, which this pass shares. The body is 0.13 s and 0.15 s at 16 threads (efficiency 0.20 and 0.16; the serial commit and the compaction of the module are most of it at this size). The table is measured without the memo of canonical forms of the match library (page [Technology mapping](/design/frontend-and-synthesis/technology-mapping/)); with it the phase `cover` of the trial of ibex takes 1.15 s where it takes 1.89 s without, and the trial 5.4 s for 6.2 s (16 threads, a host at load 55 to 70). What is left is serial for a reason: a critical round of the remap covers one region (544 to 1334 cells in the four critical rounds of the trial of ibex), so there is no second region to cover beside it, and the recovery judges its moves one after the other, because each move spends the slack budget of the endpoints the moves before it left.
- The pass does not raise the peak memory of its step: the step stays at the size of the process before it.
- The growth of the flow at ibex 700 ps (+37 % wall, peak memory 2.2 to 4.0 GiB by the medians) is in the two placed optimisation steps, which repair timing on the global and on the legal placement: the first takes 109 to 143 s without the pass and 137 to 177 s with it over the five periods, at a peak of 1.9 to 2.8 GiB and 3.3 to 4.3 GiB, on a netlist that is 5 % larger and has other critical paths. No step before it changes its peak. The time of that step is the timer sync after each edit (84 % of the samples of its worker threads are the forward pass, 70 % the waveform solve of the wire delay): about 25 ms of wall time for each sync on a quiet host, 2466 syncs of the setup and restructuring phases without the pass and 2439 with it at 700 ps (the step takes 105 s and 109 s), and 2309 against 3662 at 693 ps, where the restructuring rounds repair 1494 and 2872 times. The edits are those of the search on other critical paths; none is repeated work. The memory is the journal: it keeps the design after every commit of the step, and a commit copies each chunk of a column it writes (65536 rows, so on this design the whole column): 0.1 MB for a resize and 2.6 MB for a buffer at 12000 cells (`crates/sc-db/tests/commit_cost.rs`), so the peak follows the number of kept edits that add a cell, not the size of the netlist.
- These designs have 15,000 and 23,000 AND gates after the script. The efficiency of the body on a design of millions of gates is not measured.

## What would change it

- The default. The pass goes on by default when the wall time of the flow grows by less than a quarter at every point of the first table with the timing gain kept. One point is above that (ibex.minimal ASAP7 700 ps, +37 % by the medians of five pairs on hosts at a load average of 20 to 40; one pair on a quiet host at 700 ps is +8 %), and the growth is in the placed optimisation, not in the pass.
- A cheaper source of the roots than a trial map with its timing remap (the pass reads only the slack of the output slots from it by default): the time the pass itself adds would fall to its body.
- A measured point where the trial gains less than the unit model of the rounds says: a second trial map after the first round.
- A measured point where a cofactor grows the area of the cover around it without a gain: a cleanup of the touched cones (`balance` or `rewrite` on a region, which needs an entry point in `sc-logic`).

## Extension points

| Point | Interface | Alternative it leaves open |
|---|---|---|
| Source of the roots | `module_times` of `sc_opt::late_cofactor`: a table of slacks by node | The placed timer, or the slack of the stage `map` |
| Arrivals | `LateModule::arrival`, `logic_opt.late_cofactor_unit_levels` | Arrivals of the trial map, or of another timer, in gate units |
| Transform of one cone | `sc_logic::cofactor::cofactor_in` on a scratch session | Two late signals at once; the select as a structural choice for the mapper [@mishchenko10] |
| Rank | `gain_of` and the order of `late_cofactor_in` | A gain weighted by the endpoints behind a root |
