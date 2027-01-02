---
title: Area recovery on the placed netlist
description: The phase recovery of optimize, which takes cells down in size after the setup repair while the design rules hold and every setup endpoint keeps the margin.
---

The setup repair makes cells larger, and it sizes a cell for the path it works on. When it ends, many cells are larger than their paths need: an endpoint that is met has slack to give, and an endpoint that is missed is decided by its worst path, so the cells on its other paths can be smaller. The phase `recovery` of `optimize` (the pass `recover_area`) takes that area back on the placement, with the placed timer as the judge.

## Decision

**On by default.** `opt.recovery.enabled` is on. In the measurement the cell area at the end of the setup steps is lower with the phase in every pair of runs, at met and at missed targets, and the worst slack of a missed point is no worse in the median (see Evidence). The known cost is run time and slack: the phase is the largest part of the setup steps at a missed point (see Evidence), and a design that meets its timing gives its slack above `opt.repair_timing.setup_margin` away for area. That cost is accepted for the area. A flow that wants to keep slack raises the margin. With the knob off, the result of `optimize` is the one without the phase.

**Where it runs.** It is the last phase of the preset of every stage of `optimize` unless `opt.recovery.enabled` is off, and it runs when `phases` names it. It runs after `setup`, `restructure` and `hold`, so it reads the timing they leave. A design with no timed setup endpoint is left as it is (`OPT0178`).

**Placement.** The phase places no cell: a smaller cell stays at the place of the cell it replaces. At a stage that must stay legal (`legalize_changed`, the default on a legal placement) a cell therefore takes only a member that fits its footprint: the same site and height, a width that is no larger, and the same supply on its lower and on its upper edge. Those are the tests of the legality check that read the master. A member of less area is not always such a member: the area is that of the Liberty cell and the footprint that of the LEF macro, and a family can have a member of less area that is wider or that is two rows tall. The step of a cell is then the nearest smaller member that fits. `OPT0307` counts the cells whose nearest member of less area was passed over and those with no smaller member that fits. The other choice is to place the changed cells on free sites, as the sizing passes of `setup` do. It was not taken: the moves come after the timer judged the steps, so the placed result has to be judged again and is taken back whole when the moves cost slack, and it builds the placement model of the design. The footprint rule keeps every step it takes, needs no placement, and changes nothing in a library where the footprint shrinks with the area (see Evidence). At a stage that is not legal every member is offered, and the legalisation after the command places the cells.

**A pass.** The published basis is the greedy sizing step of TILOS [@fishburn85] run downwards: where the slack allows, a cell takes a smaller size. The recovery step of the published resizer walks the drivers with slack one size down in the same way [@openroad-rsz-source], and an area recovery under required times is the last step of a delay-optimal mapping [@chen04]. The steps of a pass are applied together and judged together, as the moves of an iteration of a discrete sizer are [@coudert97], and a set that is worse is searched by halving [@hwang72].

```mermaid
flowchart TD
  cand["Candidates that are not settled"] --> rules["Design-rule trial of each step, in parallel"]
  rules --> fit["Fit rule on the placed timer, in topological order, with a shared slack budget"]
  fit --> commit["One commit and one timer sync for the accepted steps"]
  commit --> keep{"Timer no worse, no new rule violation, no hold harm?"}
  keep -->|yes| next["Keep, next pass"]
  keep -->|no| read["Read what got worse: endpoints that lost slack, new rule violations, harmed hold endpoints"]
  read --> suspects["Suspects: steps on the worst paths of those endpoints and next to them, or near those pins"]
  suspects --> rest["Take the part back, commit the steps that are no suspect"]
  rest --> commit
  suspects --> sus["Then search the suspects the same way, one cone first"]
  sus --> commit
```

1. **Candidates.** A candidate is a library cell whose size family has a member of smaller area in its own Vt class. A buffer or an inverter stays within its Liberty `cell_footprint`. A cell at the least area of its family is never a candidate, so the work of a pass follows the cells that were sized up, not the design. The candidates are put in topological order once: a resize changes no connection.
2. **The size of a step.** A candidate takes the next smaller member of its family, never the smallest at once. The load a cell presents and the slew it gives both change with its size, so the neighbours of a cell are judged again after each step. A cell whose step was kept with room to spare asks for more sizes in the next pass: one more for each two times the loss of that step would fit again at every endpoint it cost, four at most (the next size of a family costs more than the one before it). Such a step is judged by the same fit rule; when it does not fit, the step of one size is judged in its place.
3. **Design-rule trial.** A step is refused when the smaller cell breaks a capacitance, transition or fanout limit on one of its output nets, or the transition limit of one of its input pins. The trial is the one the design-rule repair makes for a resized driver.
4. **Fit rule.** The placed timer evaluates the cone of the step without a commit, with the wires of the committed placement. Every setup endpoint the cone reaches must stay at or above `opt.repair_timing.setup_margin`, and an endpoint that is below the margin must get no worse. The steps of a pass share a slack budget: the loss a step causes at an endpoint is charged to that endpoint, and a later step is judged with the losses of the steps accepted before it. Only a loss is charged; a gain on one path is no slack for another. The steps are judged in topological order. The cone of a step that an endpoint refuses ends at that endpoint.
5. **One commit and one sync.** The accepted steps of a pass are one transaction and one update of the timer.
6. **Keep rule.** The timer after the sync is compared with the timer before the pass. The pass is kept when the worst setup slack is at or above the smaller of its value before and the margin, the total slack below the margin and the number of endpoints below it are no worse, the nets around the changed cells break no design rule that held before, and the hold guard finds no harm. The design rules are compared violation by violation, not by their number, so a new violation cannot hide behind one that the pass cleared.
7. **Search of a worse part.** A part that the keep rule refuses is taken back, and the timer, which still holds it, says what got worse. The *suspects* are the steps whose cell is on the worst path of an endpoint that lost slack against the last kept state (the 4096 that lost most) or next to such a cell (a path is slower by its cells and by the load a cell next to it puts on its nets), the steps within two nets of the pin of a design-rule violation that is new, and the steps on or next to the early worst path of a harmed hold endpoint. The suspects are a guide, not a proof: a step on a path hidden behind the worst one is not named, and the keep rule still judges every part. The steps that are no suspect (the rest) are committed in one go and judged by the keep rule; the suspects are searched afterwards, on the state the rest leaves, by the same rule, the first one cone before the commit. A part with no suspect, with more than half of its steps as suspects, or that a cone found worse before its commit (there is no state to read) is split in two halves instead [@hwang72], the first half first, and a rest that is worse is halved with no evidence. Every worse part of two steps or more splits into two parts with a step each, so a part of `n` steps costs at most `2 n - 1` tries whatever the evidence says. A single step that is worse is left out of the later passes (`OPT0176`, with the commits, the cones and the parts the evidence split). The keep rule is never relaxed: every kept part is judged by the timer after its commit.

**Why a part is searched.** The fit rule reads one step at a time on the timer before the pass, and the slack of an endpoint is that of its worst path. Two steps that each slow another path of one endpoint change nothing alone and are worse together. Only the timer after the commit sees such a set. Taking the whole pass back for it would lose every step of the pass. Halving alone costs two tries for each level down to a bad step; the timer that still holds the worse part names where to look, so the search tries a small set.

**What the evidence misses.** The worst path of an endpoint in the committed state runs through a suspect, and the paths of the same endpoint that a step of the rest slowed are hidden behind it. The rest of a part is so sometimes worse once more, and then it is halved. The first pass of `cva6.narrow` shows it (see Evidence). A search of the rest by its own evidence a second time took as many commits as the halving (613 against 608), so the rule stays the simple one.

**Settled steps.** A step that a design rule refuses, that the fit rule refuses on its own, without the budget, or that the timer judges worse alone after its commit, is settled. It is tried again only after a cell next to its cell changed: a driver of one of its input nets or a load of one of its nets. A pass so works on what the pass before it may have changed and not on every candidate again. A step refused only for the budget is not settled, because the next pass starts with an empty budget. A cone that ends at an endpoint the budget refuses does not see a later endpoint that would refuse the step alone, so such a step is judged again in the next pass.

**Hold guard.** A smaller cell is slower, so its own delay never lowers a hold slack, but its smaller input pins speed up the stage in front of it. The cone evaluation gives the setup side only, so hold is read on the timer after the sync: a hold endpoint below zero that is below its slack at the start of the phase by more than `opt.repair_timing.ripple_ps` takes the part back. The floor is that of the start of the phase and not of the last kept part, so the ripple is allowed once. The guard is the one of the hold repair.

**What is never sized.** A cell with a fixed place, a cell the hold repair inserted, a cell with a pin on the clock network, and a cell `set_dont_touch` marks (`OPT0090`). Every sequential cell has its clock pin on the clock network, so sequential cells keep their size. A cell never changes its Vt class.

**Stop rule.** The passes end when one accepts no step, or after `opt.recovery.max_passes` passes (`OPT0175` when the last pass still took cells). `OPT0174` is the summary of the phase.

**Reuse.** The fit rule and the slack budget are those of the area recovery of the stage `remap` of `synthesize` (see [Mapping with timing](/design/frontend-and-synthesis/timing-driven/mapping-with-timing/)): one function judges a downsize on the gain timer of synthesis and on the placed timer, and only the floor differs (zero there, the setup margin here). The design-rule trial is that of the design-rule repair, the hold guard that of the hold repair, and the timer is the one the setup repair leaves in the session, so the phases share it.

**Check.** A resize keeps the function of a cell. With `run.self_check` each commit of the phase is checked independently (`OPT0004`).

**Parallel and serial.** The scan for the candidates, the guards that read the timer (the clock network and the marks) and the design-rule trials run in parallel, one slot per input, in input order. The update of the timer after a commit is the parallel update of the timer. A cone computes a level in parallel when the level has at least a fixed number of vertices; on a timer with wires that number is 16, because a vertex there solves its stage on the wire and costs about 25 us (see Evidence); without wires it is 1024. The cones of a pass run one after the other. That is the serial part, and it is ordered for two reasons: a cone is written into the one timer and put back, so two cones cannot share it, and the budget makes the answer of a step depend on the steps accepted before it. Its size is one cone for each step that is not settled, one more for a jump that does not fit, and one for each suspect part or half the search tries before its commit. The worst paths of the endpoints that lost slack are read in parallel, one task per path. The result is the same at any thread count.

**Memory.** The phase holds the candidate list, the budget (one entry per endpoint that a cone of the pass reached), the sizes asked for (one entry per step the last pass kept) and the nets around the steps of a part, the setup endpoints below the margin of the last kept state (one entry each, the list the timer makes for its figures anyway) and, for a part that is worse, the worst paths of the at most 4096 endpoints that lost most and the cells next to them. A cone holds the values it wrote, to put them back. No other array is sized by the design. The journal of the database grows with the commits, as for every other phase.

### Buffers that cost no timing

**Decision.** Before the pass `recover_area`, the phase runs the pass `recover_buffers` (`opt.recovery.buffers`, on by default): it takes out the plain buffers whose removal costs no timing. The sizing pass steps a cell down and never removes one, and the pass `remove_buffers` takes buffers out with no timing judgement, so a buffer that a repair put in for a state that later edits changed, or a buffer of the netlist on a net with slack, stayed in the design. The buffers go first, because the area recovery then sizes the cells that drive more.

**Rule.** The candidates are the plain buffers that the removal of every buffer may take (the candidates of `remove_buffers` with the scope `all`): a buffer by its Liberty function with no other connected pin, not inserted by the hold repair, with no Liberty `dont_touch`. No candidate is: a buffer with a pin on the clock network, a buffer that `set_dont_touch` marks or whose input or output net it marks (`OPT0090`), a buffer whose input net a constraint names (its loads would join a net that an exception reads), and a buffer the removal planner keeps. The planner reads the buffer and the net it drives: a fixed place, a port, routing, a constant or another driver on that net, a constraint that names the buffer or that net, a loop. It does not read the input net, so a buffer behind an input port may go and the net of the port stays. A pass first filters the candidates in parallel. A buffer is held back for the pass when the setup slack at its output pin is below `opt.repair_timing.setup_margin`, since a buffer on a failing path is left to the unbuffer move of the setup search, or when `opt.max_fanout` is set and its loads do not fit that limit on the driver in front, by the fanout test of that move [@openroad-rsz-setup-code]. With no limit from the knob there is no fanout filter: the built-in limit of that move is not used, and the limits of the library and the constraints are read by the judge. A buffer held back is not tried in the pass; the summary counts them by reason, so the buffers taken out, left, filtered and held add up to the candidates. The buffers that pass are taken out in one commit, with buffers in series as one tree of the removal planner, and the timer is read once: they stay out when the keep rule of the area recovery holds, that is the setup figures below the margin are no worse, the nets around the buffers break no design rule that held before, and no hold endpoint is harmed against the start of the run. There is no cone before the commit, because the cone of the timer stands for a resize and not for a removal.

**A part that is worse.** It is searched as a part of the area recovery is: the timer names the cells next to the endpoints that lost slack, the new violations and the harmed hold endpoints, and a tree of buffers is a suspect when the cell that drives its root net or one of its loads is among them, because the buffers themselves are gone when the timer is read. The buffers that are no suspect go in one commit, the suspects are searched the same way or in halves, and a buffer whose removal is worse alone stays and is not tried again in the run (`OPT0309`).

**Passes and stop.** A pass that took buffers out is followed by one on the candidates the filter held back, read again on the timer the removals left, at most `opt.recovery.max_passes` passes (`OPT0312`). `OPT0308` is the summary, and a design with no timed setup endpoint is left as it is (`OPT0310`).

**Placement.** The pass places no cell. Deleting a cell keeps a legal placement legal, so the pass is the same at a stage that must stay legal.

**Reuse.** The guard is read from the placed timer of the pass, so no second timer is built. The candidates, the guard, the grouping into trees, the edit and its independent check (`OPT0094` with `run.self_check`) are those of the buffer removal. The session on the placed timer, the judge, the nets around a part, the keep rule and the search of a worse part are those of `recover_area`. The nets a removal leaves with no pin are deleted once at the end of the pass, because a net deleted in the middle makes the timer number its nets again.

**Parallel and serial.** The scan for the candidates, the clock guard, the filter of a pass and the plans of the trees of a part run in parallel, one small unit each, in instance order. The commits and the judgement of each are serial: each part is judged on the state the part before it left, on one timer. A pass whose buffers all go costs one commit. The output is the same at any thread count.

**Memory.** The candidate list, the settled buffers, the guard of the candidates, the hierarchy index of the command (patched by each commit and put back by an undo) and, per part, its plan, the nets around its buffers and the cells next to its trees.

**Measured.** `cargo xtask bench corpus pnr --kit K --variant V --period-ps P --stop-after legalize_new --timing-steps optimize_global,optimize_legal --threads 16`, from RTL, `opt.recovery.buffers` off against on, one run each. The worst setup slack, the cell area and the count of buffers are those after the last phase of the step `optimize_legal`.

| point | worst slack in ps, off and on | cell area in um2, off and on | buffers, off and on |
|---|---|---|---|
| `ibex.minimal`, ASAP7, 700 ps | -416.8, -415.5 | 2048.7, 2036.8 | 1519, 1358 |
| `ibex.minimal`, ASAP7, 1300 ps | 0.8, 0.8 | 1810.4, 1774.4 | 787, 295 |
| `cv32e40p.default`, ASAP7, 1000 ps | -43.8, -42.2 | 2902.5, 2877.0 | 1289, 928 |
| `ibex.minimal`, sky130, 8000 ps | -12.6, 0.7 | 117197, 113164 | 1886, 950 |

The cell area is 0.6 to 3.4 % lower and no point is slower; the sky130 point meets its target with the pass and misses it by 12.6 ps without. The two `ibex.minimal` points on ASAP7 were also run at the period plus and minus 0.5 % and 1 %, with a build whose filter also held back a buffer with more than ten loads when no fanout limit is set, so it took fewer buffers out. At 700 ps the worst slack with the pass less the one without is 0.9, -2.5, 2.6, -0.8 and -0.5 ps (periods 700, 704, 697, 707 and 693 ps), for 0.2 to 0.6 % less cell area and 5 to 10 % fewer buffers. At 1300 ps all ten runs meet, with 0.7 to 1.0 % less cell area and 31 to 40 % fewer buffers. At the missed points most buffers are on paths below the margin, which the filter leaves to the setup repair.

**Cost.** `ibex.minimal` on ASAP7 at 700 ps, the same command at 1 and at 16 threads, main and the head back to back on one host with other load (load average 22 to 44 during the runs at 16 threads and 53 to 61 during those at 1 thread, so the wall times are good to tens of percent; the counts are exact). The step is one `optimize -stage placed` with all its phases; the peak memory is that of its process.

| step, threads | wall s, main and head | CPU s, main and head | peak RSS MiB, main and head |
|---|---|---|---|
| `optimize_global`, 16 | 384, 404 | 2632, 2756 | 4152, 4138 |
| `optimize_legal`, 16 | 146, 117 | 1010, 644 | 921, 817 |
| `optimize_global`, 1 | 1187, 1224 | 1215, 1253 | 4059, 4057 |
| `optimize_legal`, 1 | 434, 250 | 445, 255 | 838, 722 |

The pass does not raise the peak memory. Its own cost:

| step | buffers out, left, commits, parts taken back | wall s at 1 and 16 threads | CPU s at 1 and 16 threads | wall s with one thread busy, at 16 |
|---|---|---|---|---|
| `optimize_global` | 136, 166, 429, 380 | 41.7, 19.3 | 42.6, 111.9 | 7.1 |
| `optimize_legal` | 16, 150, 331, 315 | 27.9, 14.0 | 28.6, 78.9 | 5.1 |

At 16 threads the pass is 2.2 and 2.0 times faster than at 1, its parallel efficiency (CPU time over wall time times threads) is 0.36 and 0.35, and one thread is busy for 37 and 36 % of its wall time. The output of the pass is the same at both thread counts. Nearly all of its time is in the commits: the read of the nets around a part (7.4 s of the 19.3 s) and the timer sync with the judgement (10.3 s), 41 ms for a commit on 16,000 cells. Most tries are taken back: 429 commits for 136 buffers here, and 1053 commits for 455 buffers in the step `optimize_global` of the 1300 ps point, which meets its target with no slack to spare. Each commit reads the figures of every setup endpoint and the hold violators of the design and reads the nets around its part through the whole timer, so the cost of a commit grows with the design, and the count of commits grows with the buffers that are worse alone. On these points that is a pass that costs commits times design.

The rules are pass cases under `crates/sc-opt/tests/passes/recover_buffers/`, each with the fault that makes it fail: a buffer with slack that is taken out, a buffer whose removal costs an endpoint its slack, a buffer whose removal breaks a design rule, a buffer on the clock network, a marked buffer and a buffer on a marked net, a buffer whose input net an exception names, one bad buffer among many that is found by the pin of its violation while the others go, an endpoint held to the setup margin, a removal that harms a hold endpoint, the pass limit and the fanout filter; one case takes six buffers in series out as one tree and one takes a buffer with twelve loads out when no fanout limit is set. `tests/it/recover_buffers_threads.rs` runs 40 groups of buffers at one and eight threads.

**Revisit when.** The knob stays on while the measurement above shows less cell area at the end of the flow with no met point lost and a worst slack of a missed point that is no worse in the median. A filter that holds back many buffers the judge would let go (the summary counts them by reason) moves the filter. Many commits per pass on a large design move the search to a judgement before the commit, which needs a cone of the timer that stands for a removal.

## Evidence

The rules are pass cases under `crates/sc-opt/tests/passes/recover_area/`, each with the fault that makes it fail: a cell with slack that goes one size down in a pass, a cell whose step left room and asks for more sizes in the next pass, the pass limit, a fixed cell, a cell on the clock network and a marked cell that keep their size, a step refused for a design rule and not tried again until a cell next to it changes, a step refused for the slack of an endpoint, an endpoint held to the setup margin, the steps of a pass that share the slack of their endpoint in topological order, a part that harms a hold endpoint and is taken back and tried again in halves, one group among six whose harmed hold endpoint names its step (3 commits, with `recover.no_evidence` more), one step among seven that breaks a design rule and is found by the pin of the violation, the hold floor of the start of the run, a new design-rule violation that does not hide behind one the part cleared, a settled step that is not judged again until a cell next to it changes, the end of the passes and a design with no timed endpoint. `tests/it/recover_threads.rs` compares a run at one and at eight threads. The cone of a set of resizes and its stop are tested in `sc-timing` (`incr/cone_tests.rs`): the set against the commit of its resizes in one transaction, bit for bit, and the stop asked once for each changed endpoint.

**Finding the steps that make a part worse.** `cva6.narrow` on sky130 (340,000 instances), the phases `setup` and `recovery` of one `optimize` step from the checkpoint after `gate_arrivals`, 8 threads, the host shared with other work (a load average of 20 to 70 while these ran, so the wall times are good to an order of magnitude and the counts and the CPU times are the figures). The old arm is main before the search by evidence, the new arm the head. The recovery phase:

| figure | old | new |
| --- | --- | --- |
| commits (one transaction, one timer sync) | 1618 | 608 |
| cones before a commit | 2896 | 1270 |
| parts taken back (undo) | 455 | 199 |
| cones of the fit rule (unchanged part) | 17458 | 17445 |
| wall time of the phase, s | 629 | 346 |
| CPU time of the phase, s | 1649 | 1084 |
| steps kept, cells smaller | 15909, 10141 | 16045, 10139 |
| cell area at the end, um2 | 13913029.9 | 13912886.0 |
| worst setup slack at the end, ps | -3273.6 | -3273.4 |
| steps left out as worse alone | 290 | 260 |
| passes | 12 | 12 |

The commits and the cones before a commit fall to 38 % and 44 % of the old counts, the CPU time to 66 %. The area and the worst slack are the same to the figure that matters (the new arm is 144 um2 smaller and 0.3 ps higher in the worst slack, of 13.9 million um2). The time of the phase is the 17,445 cones of the fit rule (311 s of CPU) and the timer updates (320 s) and the cones before the commit (333 s); reading what got worse costs 2.2 s of CPU for 199 reads. The peak memory of the phase is 2.9 GB against 2.0 GB in these two runs, which differ by that much in the untouched setup phase too (1.95 to 2.79 GB in four runs of the old and new arms).

*How large the suspects are.* In the first pass the part of 10,044 steps is worse: 1414 endpoints lost slack against the base and 198 design-rule violations are new. The suspects are 2083 steps (21 %) with the paths of up to 4096 endpoints read. The worst paths of the 64 endpoints that lost most (the first try) named 1492 steps; with every losing endpoint read, the rest still failed with 288 endpoints losing (a path hidden behind a suspect), against 1113 with 64 read. Over the 199 parts that were worse in the run (the suspects of the first part of each, with the evidence of every later part): 57 were single steps, 74 had at most half of their steps as suspects (split by evidence), 49 had all steps as suspects (they are halved), 16 had more than half and were halved, and 3 had none (their endpoints that lost slack have worst paths with no step next to them) and were halved.

*What it did not do.* A rest that is worse (the first pass: 7961 steps, 288 endpoints still losing) is halved; searching it by its own evidence a second time took 613 commits against 608.

*Small designs.* `ibex.minimal` and `cv32e40p.default` on sky130 to the step `cts`, `--threads 8`: the end of each timing step is the same to the last digit in both arms (setup slack, total slack, hold slack, cell area, 0 design-rule violations at the end). The step `timing_gp` of `ibex.minimal` takes 5.5 s and 16.7 s of CPU against 7.5 s and 20.5 s, with 7 parts taken back against 9 (15 commits and 12 cones in the new arm); `timing_legal` 2.9 s of CPU against 4.4 s. On `cv32e40p.default` no part is worse and the two arms differ by the 2 commits the new arm counts.

**Where the time went.** `cargo xtask bench corpus pnr --kit K --variant ibex.minimal --period-ps P --stop-after legalize_new --timing-steps timing_gp,timing_legal --threads 16`, from RTL, with the phase times of `phases.json`. Before this design of the pass, on ASAP7 at 1000 ps (a missed target) the phase took 261 s in the two setup steps on a host with a load average of 44: 229 s in 2941 cones of single steps, 20 s in the timer updates of 239 commits and 11 s in the reads around them, with one thread busy for 90 % of the time. On sky130 at 8000 ps it took 65 s: 31 s in 3727 cones, 22 s in the timer updates of 671 commits and 11 s around them. A cone on ASAP7 computes about 3200 vertices in 58 levels, 55 vertices a level, at about 25 us a vertex (the stage on its wire with the driver waveform); a level below 1024 vertices ran on the calling thread.

**The bound of the pool for a cone.** One host, 16 threads, a load average of 4 to 13, a build of this pass that read the bound from the environment (and asked for one more size for each loss that fits again, not each two). The phase in both setup steps:

| kit, target ps | bound, vertices | phase wall s | phase CPU s |
|---|---|---|---|
| ASAP7, 1000 | 1024 | 251.3 | 309.5 |
| ASAP7, 1000 | 128 | 155.4 | 378.4 |
| ASAP7, 1000 | 16 | 78.2 | 471.6 |
| sky130, 8000 | 1024 | 62.7 | 92.0 |
| sky130, 8000 | 128 | 55.6 | 139.8 |
| sky130, 8000 | 16 | 39.6 | 278.2 |

The pass before this design took 275.6 s and 427.1 s of CPU on ASAP7 and 52.5 s and 202.3 s on sky130 on the same host. The bound is 16: the wall time falls at every step, and the CPU time it adds is the cost. With the bound at 1024 the other changes alone give 9 % on ASAP7 and lose 19 % on sky130, where a cone is cheap and the cone of a half replaces a timer update that already ran in parallel.

**Tried and not kept.** Judging a run of steps as one set by one cone, a set that fits taken whole and one that does not halved. On ASAP7 at 2000 ps it judged the pass with 41 cones in place of 127 in the same time (9.5 s against 9.2 s): the cone of a set computes the vertices behind each of its members in full, so it costs about what its members cost. On sky130 at 8000 ps it ran about 40 % more cones. A cone that ends at the endpoint that refuses its step is kept, though the measurement above shows a small gain: a refused step still computes most of its cone.

**Measured, the head against main.** The same command, from RTL, `--threads 16`, on three targets of `ibex.minimal` on ASAP7 (700 and 1000 ps are missed, 2000 ps is met), two on sky130 (8000 ps at the edge, 13000 ps met) and `cv32e40p.default` on ASAP7 at 1000 ps. Each point runs five times, at the period and at the period plus and minus 0.5 % and 1 %. The two arms are two binaries, main before this design of the pass and the head, in the same flow with the phase on; the two arms of a period ran back to back on one host with a load average of 2 to 7 at the start of the first setup step. The figures are the median and the range of the five runs: the cell area and the worst setup slack at the end of the phase in the step `timing_legal`, the wall and CPU time of the phase and of the two setup steps together, the share of the wall time of the phase with at most one thread busy, the peak memory of the run, and the size steps and passes of the phase in both steps. No run ended at the pass limit.

| kit, design, target ps | arm | n | cell area um2 | worst slack ps | phase wall s | phase CPU s | one thread busy % | setup steps wall s | setup steps CPU s | peak memory MiB | size steps | passes | at pass limit |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| ASAP7, ibex.minimal, 700 | main | 5 | 1912.7 (1888.0 to 1917.8) | -700.6 (-721.0 to -685.7) | 236.2 (231.2 to 244.2) | 424.3 (414.9 to 459.9) | 88 (87 to 89) | 324.5 (307.3 to 357.0) | 873.9 (788.7 to 1109.2) | 2667 (2554 to 2974) | 616 (561 to 726) | 12 (11 to 13) | 0 |
| ASAP7, ibex.minimal, 700 | head | 5 | 1913.2 (1888.4 to 1916.7) | -705.8 (-716.9 to -686.6) | 75.8 (68.9 to 84.3) | 428.9 (375.9 to 457.5) | 23 (22 to 25) | 162.9 (144.8 to 198.3) | 872.5 (756.6 to 1080.1) | 2711 (2582 to 3056) | 636 (568 to 802) | 10 (9 to 13) | 0 |
| ASAP7, ibex.minimal, 1000 | main | 5 | 1956.0 (1870.1 to 2008.5) | -364.5 (-417.5 to -358.5) | 263.7 (193.2 to 277.4) | 423.6 (307.4 to 575.8) | 89 (85 to 93) | 376.0 (267.6 to 404.5) | 1022.7 (693.2 to 1182.1) | 3619 (2206 to 4282) | 612 (485 to 871) | 13 (12 to 15) | 0 |
| ASAP7, ibex.minimal, 1000 | head | 5 | 1956.0 (1870.3 to 2006.0) | -369.1 (-415.0 to -356.7) | 77.6 (68.3 to 107.2) | 469.3 (375.4 to 592.0) | 24 (21 to 25) | 193.7 (137.1 to 218.2) | 1098.2 (746.1 to 1155.8) | 3574 (2325 to 4612) | 644 (521 to 919) | 10 (9 to 11) | 0 |
| ASAP7, ibex.minimal, 2000 | main | 5 | 1737.5 (1718.9 to 1737.9) | 1.0 (0.9 to 3.4) | 26.6 (10.7 to 34.3) | 51.1 (15.0 to 85.9) | 88 (76 to 95) | 28.8 (12.6 to 36.3) | 60.2 (22.9 to 92.9) | 629 (627 to 629) | 221 (120 to 288) | 15 (13 to 15) | 0 |
| ASAP7, ibex.minimal, 2000 | head | 5 | 1737.5 (1718.9 to 1737.8) | 1.7 (0.9 to 3.4) | 11.2 (3.5 to 18.0) | 69.8 (19.8 to 116.0) | 22 (20 to 25) | 13.2 (5.6 to 19.9) | 78.7 (27.7 to 123.5) | 629 (626 to 650) | 226 (120 to 286) | 7 (7 to 8) | 0 |
| sky130, ibex.minimal, 8000 | main | 5 | 119905.0 (116884.6 to 121223.8) | -1.6 (-23.4 to 0.6) | 60.7 (51.7 to 79.1) | 248.8 (193.6 to 308.5) | 64 (58 to 69) | 96.6 (85.7 to 214.8) | 501.4 (419.0 to 1190.8) | 1930 (1506 to 4331) | 1005 (872 to 1181) | 11 (10 to 14) | 0 |
| sky130, ibex.minimal, 8000 | head | 5 | 119116.7 (117342.5 to 121253.8) | -1.5 (-11.0 to 0.4) | 41.4 (33.6 to 47.0) | 305.0 (245.5 to 343.3) | 12 (11 to 12) | 74.0 (62.8 to 166.7) | 519.4 (442.1 to 1130.5) | 1831 (1517 to 4401) | 1030 (919 to 1144) | 10 (9 to 12) | 0 |
| sky130, ibex.minimal, 13000 | main | 5 | 103579.3 (103544.3 to 103591.9) | 44.1 (21.5 to 54.4) | 1.5 (1.2 to 1.9) | 4.7 (2.5 to 8.6) | 68 (56 to 90) | 2.3 (2.0 to 2.8) | 7.8 (5.5 to 11.9) | 472 (470 to 494) | 136 (127 to 139) | 8 (5 to 9) | 0 |
| sky130, ibex.minimal, 13000 | head | 5 | 103579.3 (103535.5 to 103591.9) | 44.1 (22.8 to 54.4) | 1.2 (0.9 to 2.3) | 8.6 (6.2 to 17.1) | 12 (10 to 16) | 2.1 (1.9 to 3.0) | 11.6 (9.4 to 20.1) | 474 (471 to 487) | 136 (130 to 139) | 7 (5 to 9) | 0 |
| ASAP7, cv32e40p.default, 1000 | main | 5 | 2751.6 (2734.7 to 2756.2) | -231.1 (-242.6 to -213.5) | 101.7 (98.1 to 112.4) | 195.3 (152.9 to 236.2) | 86 (84 to 92) | 151.4 (135.8 to 178.7) | 402.4 (358.6 to 553.9) | 3336 (2560 to 3672) | 662 (607 to 716) | 16 (11 to 17) | 0 |
| ASAP7, cv32e40p.default, 1000 | head | 5 | 2751.1 (2734.3 to 2758.6) | -232.3 (-240.7 to -212.6) | 45.0 (38.1 to 49.2) | 231.4 (195.3 to 252.9) | 23 (22 to 25) | 93.5 (80.5 to 118.1) | 457.0 (393.2 to 579.4) | 3292 (2621 to 3654) | 682 (609 to 833) | 9 (9 to 12) | 0 |

Paired, the head against main of the same period, median and range of the five pairs:

| kit, design, target ps | pairs | cell area, head less main, % | worst slack, head less main, ps | phase wall, main over head | setup steps wall, main over head | phase CPU, head over main |
| --- | --- | --- | --- | --- | --- | --- |
| ASAP7, ibex.minimal, 700 | 5 | -0.03 (-0.23 to +0.03) | -0.8 (-5.2 to +4.1) | 3.05 (2.90 to 3.43) | 1.95 (1.80 to 2.24) | 1.00 (0.91 to 1.02) |
| ASAP7, ibex.minimal, 1000 | 5 | -0.02 (-0.18 to +0.01) | +0.1 (-4.6 to +2.5) | 2.86 (2.59 to 3.40) | 1.93 (1.81 to 2.17) | 1.07 (1.02 to 1.22) |
| ASAP7, ibex.minimal, 2000 | 5 | +0.00 (-0.01 to +0.00) | +0.0 (-0.9 to +1.8) | 2.39 (1.73 to 3.03) | 2.18 (1.65 to 2.28) | 1.36 (1.32 to 1.48) |
| sky130, ibex.minimal, 8000 | 5 | +0.02 (-0.82 to +0.39) | -0.2 (-1.9 to +23.5) | 1.53 (1.40 to 1.71) | 1.26 (1.19 to 1.54) | 1.27 (1.09 to 1.38) |
| sky130, ibex.minimal, 13000 | 5 | +0.00 (-0.01 to +0.00) | +0.0 (+0.0 to +9.4) | 1.25 (0.85 to 1.38) | 1.10 (0.93 to 1.21) | 1.98 (1.25 to 2.52) |
| ASAP7, cv32e40p.default, 1000 | 5 | -0.02 (-0.05 to +0.15) | +0.9 (-1.2 to +2.4) | 2.32 (2.23 to 2.57) | 1.67 (1.51 to 1.73) | 1.17 (1.07 to 1.28) |

- **Area and slack.** The cell area differs by 0.03 % or less in the median of every point and the worst slack by less than 1 ps, inside the range of the five runs of either arm. The steps the two arms take are not the same (the head takes more sizes in fewer passes), so single pairs differ in both directions.
- **Run time.** The phase is 2.3 to 3.1 times as fast on ASAP7 and 1.2 to 1.5 times on sky130 in the median, and the two setup steps together 1.7 to 2.2 times and 1.1 to 1.3 times. At sky130 13000 ps the phase takes about a second in both arms.
- **CPU time.** The phase uses 1.0 to 1.4 times the CPU time of main on the missed and edge points and twice at sky130 13000 ps (4.7 s to 8.6 s): the levels of a cone on the pool.
- **Passes.** The phase ends in fewer passes at every point (7 against 15 at ASAP7 2000 ps) for the same or more size steps.
- **Memory.** The peak memory of the run is the same within 6 % in the medians.

**Threads.** `ibex.minimal`, ASAP7, 1000 ps, the phase in both setup steps, one host, a load average of 2 to 5. The parallel efficiency is the CPU time over the wall time times the threads.

| arm | threads | phase wall s | phase CPU s | parallel efficiency % | one thread busy % | peak memory MiB |
| --- | --- | --- | --- | --- | --- | --- |
| main | 1 | 341.6 | 344.5 | 101 | 100 | 4499 |
| main | 8 | 268.8 | 379.1 | 18 | 92 | 4578 |
| main | 16 | 263.4 | 411.2 | 10 | 93 | 4569 |
| head | 1 | 279.8 | 282.2 | 101 | 100 | 4408 |
| head | 8 | 87.5 | 378.5 | 54 | 26 | 4582 |
| head | 16 | 77.6 | 470.0 | 38 | 21 | 4477 |

The cell area and the worst slack at the end are the same to the last bit at 1, 8 and 16 threads in each arm. On one thread the head is 1.2 times as fast as main: that is the work it saves. The rest is the levels of the cones on the pool. One thread is busy for 21 % of the wall time at 16 threads: the levels below the bound, the transactions and the order of the steps.

**The footprint rule on the open kits.** `cargo xtask bench corpus pnr --kit K --variant ibex.minimal --stop-after legalize_new --threads 16` from RTL, with and without the rule, one run each (ASAP7 with `--cpu-limit 36000`, because the kit has no stage budgets). The figures are those of the phase `recovery` of the legal-stage `optimize`.

| Kit, period | Rule | Cells taken down | Size steps | Cell area before, um2 | Cell area after, um2 | Worst setup slack after, ps | Passed over (`OPT0307`) | Cells moved by the legalisation after |
|---|---|---|---|---|---|---|---|---|
| ASAP7, 1000 ps | off | 185 | 248 | 1972.339 | 1967.454 | -133.614 | | 0 |
| ASAP7, 1000 ps | on | 185 | 248 | 1972.339 | 1967.454 | -133.614 | 0 | 0 |
| sky130, 13000 ps | off | 8 | 8 | 99983.392 | 99972.131 | 13.365 | | 0 |
| sky130, 13000 ps | on | 8 | 8 | 99983.392 | 99972.131 | 13.365 | 0 | 0 |

In both kits the footprint shrinks with the area within a family, so the rule passes over no member and the result is the same. The rule is for a library where a member of less area is wider or taller; the cases `a_step_that_keeps_the_placement_legal_*` of `sc-opt` show it on such a library.

## Revisit when

The phase stays on while, on the measurement above, the cell area is lower with it at every point, a met point stays met, and the worst slack of a missed point is no worse in the median. A design class where one of these fails turns it off for that class or by default.

The known costs are the open items:

- **The cones run one after the other.** A cone is written into the timer and put back, so the steps of a pass are judged serially and only the levels of one cone run in parallel. A cone that reads the timer and writes into a store of its own would let the cones of a pass run at once, each on one thread, with the budget applied to their answers in order. That changes the decision on the serial part and on the bound of the pool, which then costs CPU time for nothing.
- **The cost of a refused step.** Most cones of a missed point belong to steps the slack refuses, and a refused step computes most of its cone before an endpoint refuses it. A test in front of the cone (a cell on the worst path of an endpoint at its floor) would refuse such a step without one.
- **The number of sizes.** A cell asks for more than one size only after a kept step that left room for two more losses. A measured loss of area or of passes on a library with many sizes per family moves that rule or its bound of four.
- **Slack given away.** A met design ends near the margin. A flow whose later steps need the slack back (legalisation, the clock tree, routing) sets `opt.repair_timing.setup_margin`; a measured loss at the end of such a flow would move the default of the margin, not of the phase.
- **Members that do not fit.** At a legal stage a cell with no smaller member that fits its footprint keeps its size. A library where `OPT0307` counts a large share of the candidates loses that area; placing the changed cells on free sites and judging the placed result would take it, at the cost named under Placement.
- **Sequential cells and Vt classes.** Sequential cells are never sized and no cell changes its Vt class, so the phase recovers no leakage by a swap to a higher Vt. Both need their own judge: a sequential cell changes the clock network and its own setup and hold checks, and a Vt swap needs a leakage figure.

## Extension points

| Point | Interface | Other published strategies it leaves open |
|---|---|---|
| The judge of a step | `sc_opt::remap::downsize_set_room_on` on a `FitTimer` | A routed timer, a timer with a clock tree, a slack-per-path filter in front of the evaluation |
| The cone of a step or a set | `sc_timing::Timer::evaluate_resizes` with its stop | A cone that reads the timer and writes into a store of its own, so that several run at once |
| The next cell of a step | `next_smaller` on the size family and the Vt class, `sizes_for` for the number of sizes | A swap to a higher Vt class, another rule for the number of sizes |
| The footprint of a step at a legal stage | `in_footprint` on the two masters | Placing the changed cells on free sites (`place_cells` of the repair steps) and judging the placed result |
| The order of the steps | the topological order of the candidates | An order by area gained per slack spent |
