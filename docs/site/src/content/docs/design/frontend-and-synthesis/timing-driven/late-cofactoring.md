---
title: Late cofactoring before the map
description: The pass late_cofactor of the stage logic_opt, which cofactors the roots that miss their required time in a trial map on their late signal before the map.
---

The pass `late_cofactor` is the entry before the last of the pipeline of the stage `logic_opt` (`sc_opt::late_cofactor::LateCofactor`, its body `sc_logic::late_cofactor`); the pass `relax_area` follows it. It is on by default (`logic_opt.late_cofactor`).

## Decision

**On by default.** The pass runs in the default flow. Of the seven measured points it acts at three: it gains at two (ibex.minimal and cv32e40p.default on ASAP7 at 1000 ps) and is no gain at one (ibex.minimal on ASAP7 at 700 ps); at the four others the trial map meets or misses by less than the margin, and the netlist is the one without the pass (Evidence). The known costs are accepted with the default:

- No gain at ibex.minimal on ASAP7 at 700 ps: the flow with the pass ends at a longer period in 3 of 5 pairs, inside the spread of the flow.
- Area where it acts: 8.8 % more at ibex.minimal on ASAP7 at 1000 ps, 1.9 % more at cv32e40p.default.
- Wall time and memory: the step `logic_opt` takes 1.1 to 2.2 times its time at every point, also where the pass changes nothing (its trial map); at ibex.minimal on ASAP7 at 1000 ps the flow takes 12.8 % more wall time and its peak memory grows from 2.6 to 4.4 GiB.

A late signal that enters the cone of a root deep keeps every gate between them above it. The generalised select transform [@berman90] moves it to the top: `f = x ? f|x=1 : f|x=0`, both cofactors are built from the other signals and one select at the root reads `x`, so the late signal is two gates below the root whatever its depth. The window between the late signal and its root, the cofactors with the constants propagated and the select at the top are those of Mishchenko, Brayton and Jang [@mishchenko10] (`sc_logic::cofactor`).

**Roots from a trial map.** The pass maps the Bit IR as it finds it once (the area cover, then the timing remap of the flow) into a fork of the database and times it with the step model and the constraints of the design: the trial of the stage `datapath`, one shared module (`sc_opt::trial_map`). A root is a node that an output slot reads (a register data pin, a port, a cell or instance pin) whose net misses its required time in the trial by at least `logic_opt.late_cofactor_min_miss` gate units (2 by default). The gate unit is the one of the arrival-driven forms of the remap (`sc_synth::Decompose::of`: the delay of the smallest usable 2-input AND cell, else the inverter, at the reference load of the step model). A root that misses by less is within reach of the sizing and the placed optimisation, and a select there costs area for a gain those steps find anyway. With no node that misses by that much in any module (a design that meets its constraints or is within that reach of them, or no clock) the pass opens no session and the Bit IR is bit for bit the one without the pass (note `SYN0931`); with no gate unit it does nothing either (`SYN0933`). A node that misses is a root only when it is an AND gate the passes of the stage may change: a gate of an arithmetic or array region, a kept multiplexer shape, an XOR gate and a cut point stay. That is known only in the session of the module, so the sessions open; when no module has a root the pass tries nothing and says so once (`SYN0942`), and a module with no root gets no `SYN0930`.

**The margin gate.** The pass acts only when the worst slack of the trial is below minus `logic_opt.late_cofactor_margin` of the longest clock period (0.10 by default; the two reads are those of the gate of `relax_area`, `sc_opt::trial_map::worst_and_period`). A trial that misses by less is a design the sizing and the placed optimisation close without the pass, and the selects cost area and run time there for nothing (Evidence). The pass then changes nothing and gives the note `SYN0945`, before the times of the nodes are read. With no clock period there is no share to take: the gate does not apply and the note `SYN0946` says so. A margin of 0 lets the pass act on any miss. The trial is mapped before clock gating, so its worst slack is that of the design with the register enables built as logic (93 to 112 ps below the trial after clock gating on ibex.minimal ASAP7, 31 ps on cv32e40p); the margin is measured on that trial.

**Arrivals are unit levels.** The arrivals that choose the late signal of a root are the unit levels of the Bit IR: every cut point (an input, a register or a cell output) at 0, a gate one unit above its latest fanin (`logic_opt.late_cofactor_unit_levels`, on by default). The trial says which roots fail; the depth says which signal to move. With the knob off, a node whose literal or complement has a net in the trial takes the arrival of that net in gate units when the net still names its signal: the node is a cut point or the cells of its gates are still in the timed design. The timing remap of the trial replaces the cells of its regions and reuses their inner nets for other signals, so the net of an inner literal of a remapped region is not its signal; with units or copies the instances are those of another design and only the cut points are read. A node without an arrival is one unit above its latest fanin. The cover that the trial times is not the cover that the stage `map` makes after the pass, so the arrivals of its inner nets rank the signals of a cone worse than the depth does (Evidence).

**The trial of a root.** The cone below a root (at most `logic_opt.late_cofactor_depth` levels, at most eight times `logic_opt.late_cofactor_window` gates) is copied into a scratch session of its own with the arrivals of its leaves as levels; inside it the levels are unit levels from those arrivals. Of at most `logic_opt.late_cofactor_candidates` signals on its critical paths, the one whose select gives the earliest root wins (ties: fewer gates, then the lower node). The gain of a trial is its level gain times the gate unit, at most the negative slack of its root: a root cannot gain more than it misses.

**Rank and budget.** The trials with a level gain of at least `logic_opt.late_cofactor_min_gain` (in gate units) are ranked by gain per gate made, ties by output slot, and committed in that order until `logic_opt.late_cofactor_budget_pct` percent of the AND gates of the module are made (20 by default). A commit tries the root again on the session as it is and makes the result by the hashed creation, so a cofactor that a root committed before already made is found and costs nothing: two roots cofactored on the same signal share their cofactors, and the budget is charged the gates made. A root whose commit does not keep the gain is left (counted as lost).

**Select fanout.** A commit puts one select on the late signal of its root, so a signal that many roots select on gets many readers, and unit levels do not see them: at ibex.minimal ASAP7 700 ps one sum bit of an adder is the late signal of 64 roots. A commit therefore reads the late signal as later by the stages of the ideal buffer tree for all its readers: the stage count of the gain regime of the step model (`sc_db::library::ideal_tree_stages` at `timing.gain_target` [@sutherland99], the count the timer and the fanout term of the mapper use, with each reader standing for one input pin) times the delay of one stage of that tree (`CellLine::stage`), in gate units. The readers are counted on the session after the gates of the root are made and before its old cone goes (an upper bound: the old gates that read the signal are still there), so the tenth root that selects on a signal is charged for the nine before it, and a select on a signal that many gates read already is charged for them. A root whose gain with that charge is below `logic_opt.late_cofactor_min_gain` is left (counted in the note `SYN0930`), and the gain of a root that is replaced is its charged gain. The level of the root before has no such charge: the rule asks a select on a signal with many readers for a larger gain, and that form is the one the measurements chose (Evidence). The trials of a round do not charge: they read the session only, and the readers of a signal are known at the commit.

The tree is built: the stage `remap` prices a net above the drive of its cell family as an ideal buffer tree, and the stage `buffer` builds the tree of every such net with a critical sink (`opt.buffer.timing_trees`, page [Sizing and buffering](/design/frontend-and-synthesis/timing-driven/sizing-and-buffering/)). In the netlist after that stage the largest fanout of a full-adder output of ibex.minimal ASAP7 700 ps is 8 with the pass and without it; between the map and that stage the select net of the 64 roots has 64 loads on a cell with one size.

**Rounds.** At most `logic_opt.late_cofactor_rounds` rounds; a round ends the pass when it replaces no root. A later round reads the levels the replacements left: the session updates the readers of a replaced root by unit delay over the changed cones. There is no second trial map: it costs as much as the first (a map and the timing remap of the whole design).

**No cleanup.** The cofactors are built as the balancing builds AND supergates (the two earliest leaves first), so they are balanced already. A `balance` or `rewrite` limited to the touched cones has no entry point in `sc-logic` (both run on the whole session), and a whole-design pass after it is not added.

**Check.** The output comparison by simulation of the commands of the script (`CompactionRefinement`) under `run.self_check`; when the pass changes nothing, the same comparison with the nodes paired by id. `synth.check` decides equivalence.

**Parallel.** The trial map and its timer are those of the stage `datapath`. The trials of a round read the session only and run in parallel, one task per root (`try_map_costed`, costed by the level of the root, which grows with its cone); a task keeps only the counts of its trial. The output is the same at any thread count (`tests/it/late_cofactor_threads.rs`).

**Serial parts.** The commit goes through the ranked roots in order and tries each again on the session as the commits before it left it. It is inherently ordered: the table of the session is shared and a root shares the cofactors of the roots before it. It costs one trial for each ranked root of a round, also for a root the budget then leaves out, because a root that shares its cofactors can still fit. The walk that settles the arrivals is one pass over the cones of the roots, and the count of the AND gates and the table of arrivals are one pass over the nodes of a module each.

**Memory.** One netlist in a fork and its timer while the trial is timed, dropped before the body runs; then the threads times one scratch session: a cone of at most eight times the window, and the cofactors of at most `logic_opt.late_cofactor_candidates` candidates of two windows each until the trial ends.

```mermaid
flowchart TD
  bit["Bit IR after the last balance"] --> trial["trial map, timing remap, step model"]
  trial --> gate{"worst slack below minus the margin of the period?"}
  gate -->|"no"| near["Bit IR unchanged, SYN0945"]
  trial -->|"no clock period: no gate, SYN0946"| times
  gate -->|"yes"| times["roots that miss by the least miss or more"]
  times -->|"no node misses"| same["Bit IR unchanged, SYN0931"]
  times --> tr["trials in parallel: cone to a scratch session, unit levels, cofactor_in"]
  tr -->|"no node that misses is a root"| none["no gate made, SYN0942"]
  tr --> rank["gain = min(level gain x unit, -slack), per gate"]
  rank --> commit["commit in rank order within the budget, shared cofactors, select fanout charged"]
  commit --> round{"replaced a root and rounds left?"}
  round -->|"yes"| tr
  round -->|"no"| out["Bit IR to clock_gating, datapath, map"]
```

## Evidence

All measurements are the benchmark flow `bench corpus pnr` up to the legal placement with the two placed timing steps, 16 threads, at five clock periods for each point (the target and 0.5 % and 1 % to each side), the pass off and on from one binary (`logic_opt.late_cofactor` set explicitly), the two arms of a period back to back on one host. "Achieved" is the period less the worst slack after the timing step on the legal placement, the median of the five periods; "pairs" counts the periods at which the pass is better, equal or worse than the flow without it. Area is the cell area after that step. `synth.check` proved every output in every run (5982 for ibex.minimal, 6616 for cv32e40p.default).

**The default against the flow without the pass.** Unit levels, a least miss of 2 gate units, a budget of 20 %, 2 rounds, the margin gate at 0.10 and the charge of the select fanout, against `logic_opt.late_cofactor=false`. Wall time, CPU time and peak memory are those of the whole flow, by the medians; "step" is the wall time of the step `logic_opt` without and with the pass.

| point | trial miss | achieved off (range) | achieved on (range) | pairs better, equal, worse | area | wall | CPU | peak memory | step |
|---|---|---|---|---|---|---|---|---|---|
| ibex.minimal ASAP7 700 ps | 126 to 130 % | 1209.0 (1163.0 to 1257.2) | 1232.8 (1208.3 to 1261.6) | 2, 0, 3 | +0.0 % | -11.0 % | -8.6 % | 3.1 to 2.7 GiB | 11.5 to 23.3 s |
| ibex.minimal ASAP7 1000 ps | 59 to 68 % | 1254.0 (1215.9 to 1353.6) | 1173.1 (1156.5 to 1248.8) | 4, 0, 1 | +8.8 % | +12.8 % | +11.0 % | 2.6 to 4.4 GiB | 11.2 to 25.0 s |
| cv32e40p.default ASAP7 1000 ps | 41 to 46 % | 1146.4 (1128.5 to 1169.8) | 1120.0 (1084.1 to 1153.0) | 3, 0, 2 | +1.9 % | +5.5 % | +1.1 % | 2.8 to 2.6 GiB | 13.1 to 27.3 s |
| ibex.minimal ASAP7 1600 ps | 0 to 1.2 % (declined or no root) | 1600.0, met | the same netlist | 0, 5, 0 | 0 | +8.6 % | +6.5 % | 0.6 to 0.6 GiB | 8.0 to 13.7 s |
| ibex.minimal ASAP7 2000 ps | met (no root) | 2000.0, met | the same netlist | 0, 5, 0 | 0 | +2.6 % | +3.1 % | 0.6 to 0.6 GiB | 4.0 to 5.4 s |
| ibex.minimal sky130 8000 ps | 5.0 to 7.6 % (declined) | 8000.0 (7925.7 to 8083.4) | the same netlist | 0, 5, 0 | 0 | +7.1 % | +2.4 % | 0.8 to 0.8 GiB | 12.4 to 24.8 s |
| ibex.minimal sky130 13000 ps | met (no root) | 13000.0, met | the same netlist | 0, 5, 0 | 0 | +3.1 % | +1.9 % | 0.4 to 0.4 GiB | 5.9 to 6.6 s |

- **Where it gains.** At the two points at 1000 ps the pass gains 81 and 26 ps by the medians, in 4 and 3 of 5 pairs. The ranges overlap at both points. At ibex.minimal the area grows by 8.8 % and the peak memory of the flow from 2.6 to 4.4 GiB; the peak is that of the first placed timing step.
- **No gain at ibex.minimal ASAP7 700 ps.** The pairs are +98.6, +38.1, -38.3, -24.4 and +45.3 ps (on minus off, periods 693 to 707). The spread of the flow over a 1 % change of the period (94 ps without the pass) is larger than the difference of the medians (24 ps), so the result is inside the spread: not a gain and not a measured loss.
- **Where the pass changes nothing.** Where the gate declines or no node misses, the netlist is the one without the pass and the wall time the pass adds is its trial map: the step `logic_opt` takes 1.1 to 2.0 times its time at these four points, and the flow 2.6 to 8.6 % more wall time.
- **ibex.minimal sky130 8000 ps.** Without the margin gate the pass acted at this point, where the placed flow closes the miss without it, and cost area, wall time and memory for no gain (the next paragraph). With the gate the pass declines at all five periods and that cost is gone: what is left is the trial map.

**The margin gate.** The worst slack of the trial as a share of the period, every run of the table above: the runs at which the placed flow meets the period without the pass, or comes within 10 ps of it, miss by 0 to 7.6 % in the trial (ibex.minimal sky130 8000 ps: 5.0 to 7.6 %; ASAP7 1600 ps: 0 to 1.2 %), and the runs at which it does not miss by 40.5 % or more. Without the gate (measured on the build before it) the pass acted at sky130 8000 ps on 15 roots and the placed flow ended at the same period with 1.6 to 2.3 % more area and 37 to 48 % more wall time. 0.10 lies between the two groups; the evidence for the value is thin: one point with a miss between 1.2 % and 40.5 %, and nothing that says where between 7.6 % and 40.5 % the pass starts to pay. The gate has no upper side: at a miss of 126 to 130 % (ibex.minimal ASAP7 700 ps) the pass acts and does not gain.

**Select fanout.** Four forms of the rule, one binary, at ibex.minimal ASAP7 (the periods 700 and 707, and 1000): the roots replaced, the most readers of one select signal, and the worst slack of the step model at the start of the stage `remap` (right after the map) against the flow without the pass.

| form | roots replaced (700, 1000) | most readers of a select signal (700, 1000) | start of remap against off: 700, 707, 1000 |
|---|---|---|---|
| no charge | 293, 172 | 167, 73 | -37, -39, +2 ps |
| the stages the readers gained since the pass first selected on the signal | 243, 166 | 167, 68 | -37, -37, +2 ps |
| at most 64 readers of a select signal | 231, 166 | 64, 63 | -45, -39, +2 ps |
| the stages of all readers (the rule) | 184, 141 | 167, 68 | +73, +142, +141 ps |

Through the whole flow at 700 ps, on minus off: the second form is worse at five of five periods (+98.3, +90.3, +0.7, +17.2, +16.1 ps), the bound of 64 readers at two of three (+103.0, +7.2, -43.5), the rule at three of five (first table). The rule leaves the roots whose gain is small against the readers of their signal and keeps a select with many readers where the gain pays for the tree: it is the only form under which the map starts ahead of the flow without the pass. The slack at the end of `remap` moves by tens of ps either way under every form and is no judge of them. At cv32e40p.default ASAP7 1000 ps the forms differ by at most four roots of 229.

The rest of this section (the selection knobs, run time and memory) was measured before the gate and the charge and has not been measured again; its numbers are those of the flow then. Each table has its own column without the pass, so it compares within itself and not with the first table: these tables have the pass better at ibex.minimal ASAP7 700 ps in 5 of 5 pairs where the first table has 2 of 5.

**The budget.** The same selection at 10 % and 5 % of the AND gates, achieved period (periods better of five) and area against the flow without the pass:

| point | off | 20 % | 10 % | 5 % |
|---|---|---|---|---|
| cv32e40p.default ASAP7 1000 ps | 1144.5 | 1124.4 (4), +2.5 % | 1124.4 (4), +2.5 % | 1148.9 (2), +0.3 % |
| ibex.minimal ASAP7 700 ps | 1266.1 | 1241.9 (5), +5.0 % | 1276.7 (1), +0.7 % | 1302.4 (0), +4.5 % |
| ibex.minimal ASAP7 1000 ps | 1291.6 | 1265.0 (4), +3.3 % | 1235.2 (4), +0.0 % | 1261.9 (4), +0.2 % |

A smaller budget does not trade gain for run time evenly: at ibex 700 ps the flow with 10 % or 5 % ends with a longer period than the flow without the pass. At cv32e40p the pass uses less than 10 %, so the two columns are one netlist. The wall time of the flow at 10 % and 5 % is within its spread of the flow without the pass at all three points (-13 % to +5 % by the medians). 20 % is the default because it is the only one of the three that is better at every point of this table.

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
- Where the flow grows with the pass, the growth is in the placed steps. In the runs of this table the flow at ibex 700 ps grew (+37 % wall, peak memory 2.2 to 4.0 GiB by the medians), and the growth is in the two placed optimisation steps, which repair timing on the global and on the legal placement: the first takes 109 to 143 s without the pass and 137 to 177 s with it over the five periods, at a peak of 1.9 to 2.8 GiB and 3.3 to 4.3 GiB, on a netlist that is 5 % larger and has other critical paths. No step before it changes its peak. The time of that step is the timer sync after each edit (84 % of the samples of its worker threads are the forward pass, 70 % the waveform solve of the wire delay): about 25 ms of wall time for each sync on a quiet host, 2466 syncs of the setup and restructuring phases without the pass and 2439 with it at 700 ps (the step takes 105 s and 109 s), and 2309 against 3662 at 693 ps, where the restructuring rounds repair 1494 and 2872 times. The edits are those of the search on other critical paths; none is repeated work. The memory is the journal: it keeps the design after every commit of the step, and a commit copies each chunk of a column it writes (65536 rows, so on this design the whole column): 0.1 MB for a resize and 2.6 MB for a buffer at 12000 cells (`crates/sc-db/tests/commit_cost.rs`), so the peak follows the number of kept edits that add a cell, not the size of the netlist.
- These designs have 15,000 and 23,000 AND gates after the script. The efficiency of the body on a design of millions of gates is not measured.

## What would change it

- The default goes back to off when a measurement of these points on a later flow has the pass worse than the flow without it at most of the points where it acts (today it is better at two of three: ibex.minimal and cv32e40p.default on ASAP7 at 1000 ps, and inside the spread at ibex.minimal on ASAP7 at 700 ps), or when `synth.check` leaves an output of a run with the pass unproved or different.
- ibex.minimal ASAP7 700 ps: a selection, a budget or an upper side of the margin that gains there, or leaves the design as it is, and keeps the gain at the two points at 1000 ps replaces the default selection.
- The margin: a measured point with a trial miss between 7.6 % and 40.5 % of the period, or a point above 100 % where the pass gains, which would say whether the gate needs an upper side.
- The trial after clock gating: the trial is mapped before the stage `clock_gating`, so it misses by more than the flow does (the register enables are logic in it). The pass `ClockGating` on a copy of the Bit IR in front of the trial would give the miss of the flow; it adds only rows, so the node times stay valid. It is not done: its notes, metrics and proofs would run twice in a flow, and a run of the pass after clock gating gained nothing by itself.
- One trial for two passes: where this pass changes nothing, the trial of `relax_area` after it is the same computation (the same worst slack to 0.1 ps at every such run), so the stage could hand the two figures on and the pass would cost nothing where it declines.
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
