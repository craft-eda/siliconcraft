---
title: Sizing and buffering
description: Buffer trees for high-fanout nets on a trial placement (built), and the design of design-rule repair, gain-based sizing, greedy upsizing and area recovery (not built).
---

`opt.buffer` is built, with the clustering builder, the dynamic program for moderate nets and the repeaters along long edges. `opt.size` and the repair of the other design-rule violations are not; the sections for them state the design the code follows.

## Decision

`opt.buffer` then `opt.size`, both in the crate `sc-opt` (the command in `sc-app`), both committing once. They run on any netlist with a library and constraints.

### What makes timing meaningful

1. Every net within the Liberty and SDC design rules: transition, capacitance and fanout.
2. Every driver within the gain range of its fitted line, so the two delay modes of the timer agree up to the fit error.
3. High-fanout nets as buffer trees.
4. Drivers sized for their load, upsized on violating paths and downsized where slack allows.

### `opt.buffer`

The command needs a uniquified design (`design.uniquify`; `OPT0003` otherwise). It runs the trial placement of `place.trial` itself (the knobs `synth.wire`, `place.global` and `place.mlg`; nothing is committed for it), builds a timer on it with `timing.hfn.mode = off` and `timing.wire = steiner`, and works on each net with at least `timing.hfn.threshold` load terminals. With `opt.buffer.topology = logical` it skips the trial, takes every sink at its driver and sums the pin capacitances (`OPT0015`). With `opt.buffer.mode = drc` it builds nothing (`OPT0014`). Mode `full` reads the slack of every sink pin from the timer (the late slack, with unconstrained pins at a large value) and puts the critical sinks near the root.

**Left alone, and counted.** Nets of the clock network (`OPT0010`), ideal nets (`OPT0011`), nets with a fixed driver (`OPT0012`), several drivers (`OPT0013`), a three-state driver (`OPT0021`), constant nets (`OPT0022`), nets with a segment in a module that a multiply instantiated block reaches, where the database refuses edits (`OPT0023`), and nets with no driver, a bidirectional terminal or no place in the hierarchy (`OPT0028`).

**Segments.** The netlist is hierarchical, and a new net cannot cross a module boundary without a new port. The tree is therefore built per module segment: the part of the flat net inside one module, joined to the next segment at ports and at the pins of child instances. The segments form a tree rooted at the driver. A port is never rebound or deleted; the only new ports are punched ports (below), and the stored hierarchy still writes and reads back with them. Segments are processed in post-order: the outer ones first, each exposing the load on its port-bound net to its neighbour.

**One level.** In a segment, the Steiner tree of the terminals (`sc-steiner`, the timer's tree parameters) is walked depth first in its defined child order, and the order is cut into clusters. A cluster is the longest run whose stage, a buffer of the largest allowed cell at the centroid, keeps its load, its worst slew and its fanout load within `opt.buffer.limit_share` times the limits. The load goes through the timer's own wire model of a hypothetical net (the pi model of the Steiner tree and its Elmore delays), so wire resistance is the one `timing.drc` sees. Each cluster takes the buffer of least area whose stage meets the same limits with a load of at most `opt.fanout_gain` times its input capacitance (0 takes `map.gain`), placed at the centroid. The next level runs on the buffer inputs. A level must reduce the number of terminals; otherwise the terminals are too far apart for one stage and the segment stops with `OPT0018`.

**The input side.** The root segment ends when the driver's own stage meets the capacitance, fanout and transition limits of its pin: the load comes from the same wire model, with the driver's own cell and its arcs to the pin, each with the transition limit of its input pin as the assumed input slew (ours), and the worst slew at the pin and at the sinks is held to `opt.buffer.limit_share` times the smaller of the pin limit and the sink limits. Any other segment ends when the load on its port-bound net fits one stage of the largest buffer, and exposes that load. A segment whose net is bound to ports keeps the ports on that net. When its fixed loads fit one stage but the clusters do not also fit the input side, the driver pin (or the pin of the child instance that the signal comes up through) moves to a new net with the clusters and the input of a buffer, and that buffer drives the port-bound net. So a driver in a child with most of its sinks in the parent gets clusters in the parent and one buffer between the driver and its port-bound net. If the fixed loads on one port-bound net, such as two output ports each already reduced, exceed one stage, the module gets a new output port (port punching, `opt.buffer.punch`, `OPT0032`). The output ports that lead to segments of the parent module that can move (entered by a pin of the one instance of the module, no port of the parent on their net, no cycle) are taken over: the final terminals of those segments join one new net of the parent module, the usual levels build its tree until it fits one stage, and a buffer in the module drives the new port from the port-bound net (its input is a terminal of the module, reduced by the levels like any other). The former ports keep their pins on nets that are left without a load, so no port is rebound or deleted. The new port is a scalar output named like its net (`sc_hfn<k>`), the module has one instance (the design is uniquified), a module of a multiply instantiated block is refused by the database (`DB0021`), and the top module cannot get a port. The grouping into one new port per segment is ours; no published method for hierarchical buffering of this kind was found. If fewer than two ports can be taken over, or the rest still exceeds one stage, the net is left as it is (`OPT0024`). A sink whose pin capacitance is above the capacitance limit of every allowed buffer goes alone behind the largest one (`OPT0016`).

**Limits.** `Timer::net_limits` resolves, once per net and before the parallel build, the SDC limits (pin, clock and design scope) and the Liberty limits of the driver and sink pins; `timing.drc` is built from the same function. A new driver takes the Liberty limits of its own output pin under the SDC limits that apply to every driver of the net. The transition limit of a stage is the smallest over its sink pins. The fanout is counted in `fanout_load` units.

**Commit.** The plans of all nets are applied in net ID order in one transaction, with names `g<k>` for instances and `sc_hfn<k>` for nets allocated in order, then checked by `verify`, which reads the log of the edit and not the plans, and committed. A failure drops the transaction. New cells are unplaced and are placed in the trial overlay at their centroid for the check that follows. The result is the same at any thread count.

**Check.** After the commit the command checks the design rules on the trial placement (new timer, same overlay with the new buffers) and reports the violations per class before and after: `opt.buffer.drc_before.*` and `opt.buffer.drc_after.*`.

**Buffers left out.** A cell of the buffer list that the timer does not see as a buffer (`OPT0029`) or that has no area (`OPT0030`) is left out with a note.

**Dynamic program.** With `opt.buffer.builder = vg`, a net that is one plain segment (the driver and leaf sinks, no port or child pin on the net) with at most `opt.buffer.dp_sinks` sinks is solved by dynamic programming over the Steiner tree of the driver and the sinks [@vanginneken90]. A larger net is `OPT0017` and goes to the clustering builder. Candidate positions are the Steiner points, the entry (behind the driver) and the points every `opt.buffer.dp_step_um` along the edges, at most 1000 per edge (the step is raised for a longer edge; ours). Going up the tree each position holds solutions of three numbers: the open capacitance of the unbuffered part below, the required time there, and the buffer area used. A wire subtracts its Elmore delay from the required time and adds its capacitance, a join adds the capacitances and takes the smaller required time, and a buffer of any allowed size closes the open part into a stage [@vanginneken90; @lillis96]. A solution is dropped when another is no worse in everything a later stage reads (open capacitance, pin capacitance, fanout, smallest transition limit) and in the number of the objective (ours: the required time in mode `full`, the area otherwise; the limits do not depend on the required time). For a lumped wire this prune is exact. A buffer is allowed at a candidate only when the stage it closes meets the limits through the same stage model as the clustering (`limit_share` times the capacitance, slew and fanout limits, the wire through the timer's own model; the gain target of the clustering applies only to the stage at the entry of a repeater chain from a buffer stage), and the solution at the driver only when the driver's stage does. The required time at a buffer input is the required time below minus the buffer delay at its load from the stage model; the wire delay and the open capacitance use the unit RC of the timer on the tree edges, which is not the load the stage model computes from its own tree of the stage, so the pruning is a heuristic where the wire is not lumped (ours). The objective in modes `threshold` and `drc` is the least buffer area among the solutions that meet the limits, the slew-constrained minimum-cost objective of [@hu07] (ties: the larger required time). In mode `full` it is the largest required time at the driver input (ties: the lower area). The required time of a sink is its late slack from the timer, which already includes the present wire and driver delay to that sink; the program subtracts the delays of the new wires and buffers from it, so the slack serves as a relative priority of the sinks (ours). A sink without a constrained path is at a large value. If no placement meets the limits at the candidate step, `OPT0031` and the clustering builder takes the net. The work is counted (`opt.buffer.vg_work`, one unit per pair of solutions joined and per solution and buffer tried at a candidate; `opt.buffer.vg_candidates`).

**Critical sinks.** In mode `full` the clustering builder keeps the sinks with a slack below `opt.critical_slack` out of the clusters, most critical first, as many as fit half a stage of the largest buffer (ours): they stay on the net of the level, near the root, which is the idea of putting critical sinks close to the source [@singh90]. The dynamic program has no such rule; its objective, the largest required time at the driver, leaves a critical sink unbuffered when a buffer costs delay and can put a far critical sink behind a repeater.

**Repeaters.** When a level of the clustering cannot reduce the terminals of a segment because they are too far apart for one stage, the dynamic program runs on the terminals of the segment with the segment's driver (or one stage of the largest buffer, for a segment entered by a pin) as the source, the fixed port loads of the segment counted in the stage at the entry, and buffers along the Steiner edges between the far terminals and at the entry. The terminals left on the input net are the unbuffered terminals and the inputs of the top buffers, and the levels go on from them. Repeaters are built once per segment, for at most `opt.buffer.dp_sinks` terminals and on a placed topology. `OPT0018` stays for what the repeaters cannot bridge, and the message gives the reason: more terminals than `dp_sinks`, no placement of buffers at the candidate step within the limits, no buffer needed by the program although the levels do not fit, or the terminals still not fitting after the repeaters; also no wire model. The call from the level step and the use of the program along edges between segment terminals, with the driver stage as the source, are ours.

**What is ours.** The cut of the Steiner order into clusters, the bisection on its length, the buffer choice, `opt.buffer.limit_share`, the transition limit as the assumed input slew of a stage, the segment and upward rules and the stop and progress rules are our own; the bottom-up clustering of sinks under a bound on each group is that of [@alpert02], the gain target is that of [@rezvani03], the dynamic program is that of [@vanginneken90] with the buffer library of [@lillis96] and the objective of [@hu07]. The candidate step, the two-number dominance test, the call of the program from the level step and its use along the edges between terminals, the entry candidate and the hold-out of critical sinks are ours. Nothing here is a published algorithm as a whole.

### `opt.size`

Not built.

1. **Initial sizing.** Each driver takes the smallest size of its family whose stage gain is at most the target gain times `opt.size.gain_slack`, in reverse topological order so loads are known.
2. **Greedy upsizing.** In rounds: take the violating endpoints, walk their worst paths, evaluate a resize of each cell on them with `Timer::evaluate`, accept the move with the best gain in worst slack per area, and commit a set of moves on disjoint cones per round. Stop at zero violators, after `opt.size.rounds`, or after `opt.size.patience` rounds without gain [@fishburn85].
3. **Area recovery.** Downsize cells whose slack after the move stays above `opt.size.recover_margin`, checked by `Timer::evaluate`, keeping the design rules.

### Moves

A resize and a buffer tree on a net are the first move kinds of `sc-opt`. A move is evaluated by the timer's what-if on its cone without committing, then committed or rolled back (see [Incremental timing](/design/timing/incremental-timing/)). The same interface carries the logic and datapath moves of [Logic and datapath by slack](/design/frontend-and-synthesis/timing-driven/logic-and-datapath/).

### Buffers and equivalence

Buffers keep the function. Inserted buffers get names that the netlist import reads as gates, so `synth.check` and the equivalence sign-off see them as logic, not as fixed cells. No record lists the buffers this step adds; later steps recognise buffers by function (`sc_synth::is_buffer`).

### Knobs

| Knob | Default | Source |
|---|---|---|
| `opt.buffers` | every usable buffer of the library set | |
| `opt.fanout_gain` | 0, which takes `map.gain` | [@rezvani03] |
| `opt.max_fanout` | 0: no extra limit | |
| `opt.buffer.mode` | `threshold` | |
| `opt.buffer.topology` | `placed` | |
| `opt.buffer.builder` | `cluster` | |
| `opt.buffer.dp_sinks` | 64 | ours |
| `opt.buffer.dp_step_um` | 20 | ours |
| `opt.critical_slack` | 0 | mode `full` |
| `opt.buffer.limit_share` | 0.9 | ours, proposed |
| `opt.buffer.punch` | true | ours, proposed |
| `timing.hfn.threshold` | 1000 | the nets this step works on |
| `opt.size.gain_slack`, `.rounds`, `.patience`, `.recover_margin` | not built | [@fishburn85] |

## Evidence

- On ibex-small with sky130 hd, our area-only netlist has no buffers, while the reference netlist has 1115 clock buffers and 108 buffers (4591 um², 3.7 % of its area). Ours has a worst slack of -13.98 ns with slews up to 8.8 ns in NLDM mode; the reference has -0.19 ns in OpenSTA. The reference flow runs `buffer; upsize; dnsize` after mapping (see [Reference synthesis](/design/frontend-and-synthesis/reference-synthesis/)).
- Buffer insertion by dynamic programming over a Steiner tree with an area or required-time objective [@vanginneken90; @lillis96], and with a slew constraint and a minimum-cost objective [@hu07].
- Fast electrical correction [@karandikar07] fixes slew, capacitance and fanout by resizing and buffering before timing optimisation.
- Trees that hold a gain target per level [@rezvani03] and group sinks bottom up [@alpert02]. The place-first order, where positions come before buffering, is the one of [@alpert07].
- Crate search, 2026-11-04 on crates.io for buffer insertion, van Ginneken, buffered Steiner, fanout tree, gate sizing and rsmt: none to adopt. `steiner-tree` 0.0.5 is not adopted; `sc-steiner` (FLUTE and Prim-Dijkstra, shared with the timer) is used.
- Tests: a hand stage model on hand designs (a hand case that pins the cluster sizes, so a bound off by one terminal fails it, and the centroids and names; `OPT0016`, `OPT0018` without a hang, `OPT0024`; the upward case; a middle module without sinks; a weak driver whose transition alone makes a level); nets of 1000, 10,000 and 40,000 sinks on a grid and at random places (fixed seed) where every stage meets its capacitance limit, no pin moves twice and every buffer chain ends at the driver; on hierarchical sky130 netlists through the command (the upward case with 3000 sinks in the parent, clean on capacitance and transition on the trial placement afterwards; a driver in the top over two children with no new port; generated flat nets of 1000, 10,000 and 40,000 sinks, all of one cell and a fixed-seed mix, where every sink is reached and capacitance, transition and fanout are clean on the trial placement afterwards; the skip notes; a failed trial, an empty buffer list and a design that is not uniquified leave the epoch); and the same checkpoint and Verilog bytes at 1, 8 and 16 threads.
- Tests of the dynamic program: a two-sink case with the Elmore delays worked by hand (the optimum is one buffer at 500 units, -8.6 ps; a slower buffer is not worth it); a brute force over every assignment of buffer sizes to at most 6 candidates on 40 random nets, where the program meets the limits at the least area, and a mutation (a prune by required time where the area is the objective) that the brute force catches; mode `full` keeps the critical sink at depth 1 for both builders; a net above `dp_sinks` is `OPT0017`; a two-point net 100,000 units long gets a repeater chain whose stages meet the driver and buffer limits where the clustering alone stops with `OPT0018`; the same bytes at 1, 8 and 16 threads with `builder = vg` and mode `full`.

### Measurements

Inputs: the netlists of `cva6.default` (200k cells) and `snitch_cluster.minimal` (1M cells) from `cargo xtask bench corpus synth` with sky130 hd and the constraints of the corpus, uniquified, `timing.hfn.threshold = 1000`, the default trial placement (`synth.wire.*`, work budget 200,000,000 units, which ends the trial of cva6 at an overflow of 0.83, above the stop of 0.3, with `PLC0408`), a release build, one run at a time on a shared host of 16 threads. Load averages (1 minute) were 4 to 19 during the runs, so times are indicative.

| Design | Threads | `opt.buffer` flow (s wall / CPU) | Peak RSS (MiB) | Trial (s) | Build (s) | Check (s) |
|---|---|---|---|---|---|---|
| cva6 | 1 | 87.4 / 86.3 | 1500 | 22.5 | 30.4 | 28.9 |
| cva6 | 16 | 21.4 / 119.9 | 1559 | 4.4 | 5.0 | 7.3 |
| snitch_cluster.minimal | 1 | 322.4 / 300.6 | 5374 | 26.6 | 137.6 | 128.0 |
| snitch_cluster.minimal | 16 | 65.1 / 363.7 | 5458 | 6.7 | 25.7 | 14.2 |

The flow is `lib.load`, `io.read_verilog`, `io.read_sdc`, `design.uniquify`, `timing.drc`, `opt.buffer`, `timing.drc`; "build" is the timer build, the check of the design rules before, the selection and the trees; "check" is the design-rule check on the result. The same flow without `opt.buffer`, on the commit before the refactor of `timing.drc` and on this one, back to back: cva6 3.8 s and 873 MiB against 4.0 s and 875 MiB at one thread; snitch_cluster.minimal 15.4 s and 2767 MiB against 16.3 s and 2767 MiB. The result is the same bytes at 1, 8 and 16 threads (test).

Violations by class after the trial placement (transition pins, capacitance nets, fanout nets):

| Design | Nets selected, buffered, given up | Buffers | Buffer area (um^2) | With trial wires before | With trial wires after | Without wires before | Without wires after |
|---|---|---|---|---|---|---|---|
| cva6 | 21, 8, 6 | 4627 | 124,182 | 88,417 / 9,047 / 0 | 57,613 / 9,043 / 0 | 0 / 8,364 / 0 | 0 / 8,358 / 0 |
| snitch_cluster.minimal | 328, 322, 0 | 43,427 | 1,183,438 | 155,420 / 6,419 / 0 | 44,118 / 6,103 / 0 | 0 / 5,563 / 0 | 0 / 5,246 / 0 |

Most violating nets have fewer than 1000 terminals and are not selected, so the capacitance count barely moves: repair of those nets is not built. The six cva6 nets given up have fixed port boundaries over one stage (`OPT0024`, a new port is needed). With the repeaters the trees of the global reset no longer stop with `OPT0018`: the same run with the repeaters switched off in the code gives 45 segments with `OPT0018` and 4591 buffers, and with them 0 and 4657 buffers; transition violations with trial wires after the trees go from 58,246 to 58,142, the capacitance count stays at 8969 against 8966.

**Dynamic program.** Work of the program on a line with a growing number of candidates (hand stage model, two buffer sizes, step 500 units; the work is one unit per pair of solutions joined and per solution and buffer tried at a candidate):

| Candidates | 20 | 40 | 80 | 160 |
|---|---|---|---|---|
| Work, objective required time | 232 | 512 | 1074 | 2196 |
| Work, objective area | 78 | 158 | 318 | 638 |

On a line the solution sets stay small, so the work is linear in the candidates; at a join the pairs multiply, so a tree with many branches grows faster. On `cva6.default` (the netlist above, 16 threads, load average 6 to 9, one run each) the default threshold gives 627,937 work units over 3416 candidates in the repeaters. With `timing.hfn.threshold = 100` and `builder = vg`, 876 nets are selected, 654 are above `dp_sinks` = 64 (`OPT0017`) and go to the clustering; 786 nets get 14,493 buffers (383,403 um²) with 1,107,001 work units over 5584 candidates, and the transition violations after the trees fall from 90,077 to 30,946. With mode `full` the work is 15,161,081 units (the required-time dominance keeps more solutions at a join) and the buffers 14,543. Wall time is 17.4 s at the default threshold, 18.0 s and 25.2 s for the two runs, peak RSS 1.6 GiB, 1.6 GiB and 1.8 GiB.

## Revisit when

- The dynamic program on moderate nets wins on worst slack, total negative slack and area over the clustering: `opt.buffer.builder` defaults to `vg`. A faster merge of the solution sets is needed if the work of a large `dp_sinks` is too high.
- Port punching leaves most `OPT0024` nets open on a design where the ports lead to segments that cannot move (ports on their net, cycles): a second grouping rule or a pin-level rebinding is needed.
- Buffer removal after placement undoes most of these trees: the default mode moves to `drc`.
- A library offers inverters but few buffer sizes: inverter pairs join the tree builders.
