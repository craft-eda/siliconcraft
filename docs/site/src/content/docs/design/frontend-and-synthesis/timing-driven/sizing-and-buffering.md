---
title: Sizing and buffering
description: Buffer trees for high-fanout nets and the logical repair of design-rule violations on a trial placement (built), and the design of the dynamic program, gain-based sizing, greedy upsizing and area recovery (not built).
---

`opt.buffer` is built, with the clustering builder, the dynamic program for moderate nets and the repeaters along long edges, and then the repair of the design-rule violations that are left. `opt.size` is not; its section states the design the code follows.

## Decision

`opt.buffer` then `opt.size`, both in the crate `sc-opt` (the command in `sc-app`), both committing once. They run on any netlist with a library and constraints.

### What makes timing meaningful

1. Every net within the Liberty and SDC design rules: transition, capacitance and fanout.
2. Every driver within the gain range of its fitted line, so the two delay modes of the timer agree up to the fit error.
3. High-fanout nets as buffer trees.
4. Drivers sized for their load, upsized on violating paths and downsized where slack allows.

### `opt.buffer`

The command needs a uniquified design (`design.uniquify`; `OPT0003` otherwise). It runs the trial placement of `place.trial` itself (the knobs `synth.wire`, `place.global` and `place.mlg`; nothing is committed for it), builds a timer on it with `timing.hfn.mode = off` and `timing.wire = steiner` (constant nets without a wire, and a net with at least `timing.hfn.threshold` load terminals with the strip bound of its wire instead of a tree, see "Delay calculation": its load is at or above that of a minimum rectilinear Steiner tree, which is not proven against the trees `timing.drc` builds), and works on each net with at least `timing.hfn.threshold` load terminals. With `opt.buffer.topology = logical` it skips the trial, takes every sink at its driver and sums the pin capacitances (`OPT0015`). With `opt.buffer.mode = drc` it builds no tree for the nets at the threshold (`OPT0014`) and only repairs violations. Mode `full` reads the slack of every sink pin from the timer (the late slack, with unconstrained pins at a large value) and puts the critical sinks near the root.

**Left alone, and counted.** Nets of the clock network (`OPT0010`), ideal nets (`OPT0011`), nets with a fixed driver (`OPT0012`), several drivers (`OPT0013`), a three-state driver (`OPT0021`), constant nets (`OPT0022`), nets with a segment in a module that a multiply instantiated block reaches, where the database refuses edits (`OPT0023`), and nets with no driver, a bidirectional terminal or no place in the hierarchy (`OPT0028`).

**Segments.** The netlist is hierarchical, and a new net cannot cross a module boundary without a new port. The tree is therefore built per module segment: the part of the flat net inside one module, joined to the next segment at ports and at the pins of child instances. The segments form a tree rooted at the driver. A port is never rebound or deleted; the only new ports are punched ports (below), and the stored hierarchy still writes and reads back with them. Segments are processed in post-order: the outer ones first, each exposing the load on its port-bound net to its neighbour.

**One level.** In a segment, the Steiner tree of the terminals (`sc-steiner`, the timer's tree parameters) is walked depth first in its defined child order, and the order is cut into clusters. A level of more than `opt.buffer.curve_terms` terminals (default 8192, `proposed`: the number is ours) is ordered along a Hilbert curve [@hilbert1891] over the places of its terminals instead: the visit order of a space-filling curve keeps nearby points close in the order, the property the curve heuristic of [@platzman89] uses for a tour, at one index per terminal and a sort, with equal places in terminal order. The tree builder took 22 s on a segment of 65,000 terminals of redmule on ASAP7. On terminals at random places in a 2 mm square (`measure_order` in `tests/it/tree.rs`, release build, best of three, `timing.pd_degree` 11 and `timing.pd_alpha` 0.45) the tree order is cheap and close to linear, and the curve about 40 times cheaper:

| Terminals | Tree order (ms) | Curve order (ms) |
|---|---|---|
| 1024 | 2.2 | 0.1 |
| 4096 | 10.0 | 0.3 |
| 8192 | 21.1 | 0.6 |
| 16,384 | 41.5 | 1.2 |
| 65,536 | 236.5 | 4.9 |

So on random places the tree order does not need the bound below 65,536 terminals; the 22 s of redmule come from its placement. 8192 keeps the tree order on every level of the designs measured so far below that size (snitch_cluster.minimal is unchanged with the curve off, apart from its `ReadAddr` nets of tens of thousands of sinks). It would change with a measurement of the tree order on clustered real placements, or with a tree builder whose cost does not depend on the placement. The index is our own 20 lines (`cluster::hilbert_index`): of the maintained crates, `fast_hilbert` (MIT, release 2.1.0 in February 2026) would fit, but one function this small does not justify a dependency; `hilbert_curve` (last release 2019) is not maintained. A cluster is the longest run whose stage, a buffer of the largest allowed cell at the centroid, keeps its load, its worst slew and its fanout load within `opt.buffer.limit_share` times the limits. The load goes through the timer's own wire model of a hypothetical net (the pi model of the Steiner tree and its Elmore delays), so wire resistance is the one `timing.drc` sees. Each cluster takes the buffer of least area whose stage meets the same limits with a load of at most `opt.fanout_gain` times its input capacitance (0 takes `map.gain`), placed at the centroid. The next level runs on the buffer inputs. A level must reduce the number of terminals; otherwise the terminals are too far apart for one stage and the segment stops with `OPT0018`.

**The input side.** The root segment ends when the driver's own stage meets the capacitance, fanout and transition limits of its pin: the load comes from the same wire model, with the driver's own cell and its arcs to the pin, each with the transition limit of its input pin as the assumed input slew (ours), and the worst slew at the pin and at the sinks is held to `opt.buffer.limit_share` times the smaller of the pin limit and the sink limits. Any other segment ends when the load on its port-bound net fits one stage of the largest buffer, and exposes that load. A segment whose net is bound to ports keeps the ports on that net. When its fixed loads fit one stage but the clusters do not also fit the input side, the driver pin (or the pin of the child instance that the signal comes up through) moves to a new net with the clusters and the input of a buffer, and that buffer drives the port-bound net. So a driver in a child with most of its sinks in the parent gets clusters in the parent and one buffer between the driver and its port-bound net. If the fixed loads on one port-bound net, such as two output ports each already reduced, exceed one stage, the module gets a new output port (port punching, `opt.buffer.punch`, `OPT0032`). The output ports that lead to segments of the parent module that can move (entered by a pin of the one instance of the module, no port of the parent on their net, no cycle) and that have a load are taken over: the final terminals of those segments join one new net of the parent module, the usual levels build its tree until it fits one stage, and a buffer in the module drives the new port from the port-bound net (its input is a terminal of the module, reduced by the levels like any other). The former ports keep their pins on nets that are left without a load, so no port is rebound or deleted. The new port is a scalar output named like its net (`sc_hfn<k>`), the module has one instance (the design is uniquified), a module of a multiply instantiated block is refused by the database (`DB0021`), and the top module cannot get a port. The grouping into one new port per segment is ours; no published method for hierarchical buffering of this kind was found. If fewer than two ports with a load can be taken over, or the rest still exceeds one stage, the net is left as it is (`OPT0024`). A sink whose pin capacitance is above the capacitance limit of every allowed buffer goes alone behind the largest one (`OPT0016`).

**Limits.** `Timer::net_limits` resolves, once per net and before the parallel build, the SDC limits (pin, clock and design scope) and the Liberty limits of the driver and sink pins; `timing.drc` is built from the same function. A new driver takes the Liberty limits of its own output pin under the SDC limits that apply to every driver of the net. The transition limit of a stage is the smallest over its sink pins. The fanout is counted in `fanout_load` units.

**Commit.** The plans of all nets are applied in net ID order in one transaction, with names `g<k>` for instances and `sc_hfn<k>` for nets allocated in order, then checked by `verify`, which reads the log of the edit and not the plans, and committed. A failure drops the transaction. New cells are unplaced and are placed in the trial overlay at their centroid for the check that follows. The result is the same at any thread count.

**Check.** The command reports the violations per class on the trial placement before the trees (`opt.buffer.drc_before.*`), after them (`drc_trees`) and after the repair (`drc_after`).

**Buffers left out.** A cell of the buffer list that the timer does not see as a buffer (`OPT0029`) or that has no area (`OPT0030`) is left out with a note.

**Dynamic program.** With `opt.buffer.builder = vg`, a net that is one plain segment (the driver and leaf sinks, no port or child pin on the net) with at most `opt.buffer.dp_sinks` sinks is solved by dynamic programming over the Steiner tree of the driver and the sinks [@vanginneken90]. A larger net is `OPT0017` and goes to the clustering builder. Candidate positions are the Steiner points, the entry (behind the driver) and the points every `opt.buffer.dp_step_um` along the edges, at most 1000 per edge (the step is raised for a longer edge; ours). Going up the tree each position holds solutions of three numbers: the open capacitance of the unbuffered part below, the required time there, and the buffer area used. A wire subtracts its Elmore delay from the required time and adds its capacitance, a join adds the capacitances and takes the smaller required time, and a buffer of any allowed size closes the open part into a stage [@vanginneken90; @lillis96]. A solution is dropped when another is no worse in everything a later stage reads (open capacitance, pin capacitance, fanout, smallest transition limit) and in the number of the objective (ours: the required time in mode `full`, the area otherwise; the limits do not depend on the required time). For a lumped wire this prune is exact. A buffer is allowed at a candidate only when the stage it closes meets the limits through the same stage model as the clustering (`limit_share` times the capacitance, slew and fanout limits, the wire through the timer's own model; the gain target of the clustering applies only to the stage at the entry of a repeater chain from a buffer stage), and the solution at the driver only when the driver's stage does. The required time at a buffer input is the required time below minus the buffer delay at its load from the stage model; the wire delay and the open capacitance use the unit RC of the timer on the tree edges, which is not the load the stage model computes from its own tree of the stage, so the pruning is a heuristic where the wire is not lumped (ours). The objective in modes `threshold` and `drc` is the least buffer area among the solutions that meet the limits, the slew-constrained minimum-cost objective of [@hu07] (ties: the larger required time). In mode `full` it is the largest required time at the driver input (ties: the lower area). The required time of a sink is its late slack from the timer, which already includes the present wire and driver delay to that sink; the program subtracts the delays of the new wires and buffers from it, so the slack serves as a relative priority of the sinks (ours). A sink without a constrained path is at a large value. If no placement meets the limits at the candidate step, `OPT0031` and the clustering builder takes the net. The work is counted (`opt.buffer.vg_work`, one unit per pair of solutions joined and per solution and buffer tried at a candidate; `opt.buffer.vg_candidates`).

**Critical sinks.** In mode `full` the clustering builder keeps the sinks with a slack below `opt.critical_slack` out of the clusters, most critical first, as many as fit half a stage of the largest buffer (ours): they stay on the net of the level, near the root, which is the idea of putting critical sinks close to the source [@singh90]. The dynamic program has no such rule; its objective, the largest required time at the driver, leaves a critical sink unbuffered when a buffer costs delay and can put a far critical sink behind a repeater.

**Repeaters.** When a level of the clustering cannot reduce the terminals of a segment because they are too far apart for one stage, the dynamic program runs on the terminals of the segment with the segment's driver (or one stage of the largest buffer, for a segment entered by a pin) as the source, the fixed port loads of the segment counted in the stage at the entry, and buffers along the Steiner edges between the far terminals and at the entry. The terminals left on the input net are the unbuffered terminals and the inputs of the top buffers, and the levels go on from them. Repeaters are built once per segment, for at most `opt.buffer.dp_sinks` terminals and on a placed topology. `OPT0018` stays for what the repeaters cannot bridge, and the message gives the reason: more terminals than `dp_sinks`, no placement of buffers at the candidate step within the limits, no buffer needed by the program although the levels do not fit, or the terminals still not fitting after the repeaters; also no wire model. The call from the level step and the use of the program along edges between segment terminals, with the driver stage as the source, are ours.

**What is ours.** The cut of the Steiner order into clusters, the bisection on its length, the buffer choice, `opt.buffer.limit_share`, the transition limit as the assumed input slew of a stage, the segment and upward rules and the stop and progress rules are our own; the bottom-up clustering of sinks under a bound on each group is that of [@alpert02], the gain target is that of [@rezvani03], the dynamic program is that of [@vanginneken90] with the buffer library of [@lillis96] and the objective of [@hu07]. The candidate step, the two-number dominance test, the call of the program from the level step and its use along the edges between terminals, the entry candidate and the hold-out of critical sinks are ours. Nothing here is a published algorithm as a whole.

### Design-rule repair

After the trees the command repairs the violations that are left, in at most `opt.buffer.rounds` rounds. The command keeps one trial placement, one parasitics estimator and one timer (`timing.hfn.mode = off`) from the trees to the last round. A round places the new buffers of the round before at their centroids on the trial overlay, syncs the timer with that commit and those moves (`Timer::sync`, see [incremental timing](/design/timing/incremental-timing/)), checks the design rules with `Timer::design_rules` (the forward pass only) and handles each net that violates in parallel, in the order capacitance, transition, fanout of its violations. The sync builds the timer again only for an edit it does not patch, such as a punched port; the metrics `opt.buffer.repair.timer.*` count per round the rebuilds by reason, the patched topology edits and the wire models built. The output equals that of a new timer every round (`tests/it/opt_stores.rs`).

**Moves.** For a net the first of these that applies:

1. The driver goes to a strictly larger cell of its family: a cell of larger area that `verify` accepts as a resize (same pins, directions, functions and sequential behaviour), not excluded by `synth.dont_use`, the Liberty `dont_use` flag or a special purpose, tried by area and then ID. The first one whose stage, estimated by the timer's wire model for the driver cell (`Timer::driver_stage_estimate`, the assumed input slew being the transition limit of the input pin), meets the limit of every class the net violates is taken. The limit of the new cell is its own Liberty limit under the SDC limits at the driver pin (`NetLimits::driver_sdc`), so a limit on a sink pin or on the driver pin holds after the change. Port drivers and fixed cells are never resized, and nothing is downsized in this stage.
2. Else the net gets a tree from the builder of the first stage (`ClusterSteiner`), once per driver: a driver that got a tree, or that was tried and gave none, is not tried again, and the net of a buffer that this stage made never gets one.
3. Else the driver goes to the first larger cell that meets the first violating class alone.

**Conflicts.** A move claims the driver instance and the design nets of its flat net; `commit_round` keeps the lowest key (first violating class, flat net) of each conflict and the others are decided again by the next check. An upsize also changes the input capacitance of the nets of its input pins. It does not hold them, because two upsizes only add load to a shared input net; but it is dropped, in key order, when an earlier winner holds one of those nets as its own, which was decided on the load it had, and a winner is dropped when an earlier upsize reads one of its nets. Without that rule the upsizes of all drivers on a shared input net, such as a reset, would run one per round.

**Edit.** The winners are applied in one transaction (`apply`, then `verify`), as the trees are.

**Stop.** The loop stops when nothing violates; when a round commits nothing (`OPT0019`, with the violations left per class); or after `opt.buffer.rounds` rounds (`OPT0009`, followed by one more check). Every move is strictly monotone (an upsize goes to a larger area, a driver gets a tree once), so over a finite library the moves run out, and no rule on the count of violations is needed: a round may leave the count unchanged or higher, for example when an upsize puts more capacitance on the input net, and the next round repairs that net. Each violation that is left gets one diagnostic: `OPT0006` for a pin above its transition limit, `OPT0007` for a net above its capacitance limit and `OPT0008` for a fanout, each with the net, the driver, the pin, the value, the limit and where the limit comes from. The drivers of data nets whose total load (pins and wire, as the design rules read it; on a bounded net the strip upper bound) is left above the gain range of the fit of one of their arcs (goal 2 above) are counted (`opt.buffer.repair.total.gain_overloads`) and one `OPT0033` names the ten with the largest gain over the top of the range, each with its cell, the net, the arc input pin, the load, the gain and the top: estimate mode clamps their delay and slew, so the transition the check reads is below the tables. The list is not one diagnostic per driver because the count is large while `opt.size` is not built: 99,083 drivers on snitch_cluster.minimal (sky130), where `opt.buffer` sizes only for the design rules. A failed run takes its commits back.

**Fanout limit.** The limit of a driver is `set_max_fanout`, else the Liberty `max_fanout`, else `opt.max_fanout`; with none of them the net has no fanout limit and `timing.drc` says so (`TIM0711`). `opt.max_fanout` reaches the timer as a fallback limit (`LimitSource::Fallback`), so the counts and the repair see the same limit. The trees also keep every stage within `opt.max_fanout`.

**What is ours.** The order of the classes, the order of the moves, the claim rule, the stop rule and the use of the stage estimate for a resize are our own. Fixing slew, capacitance and fanout by resizing and buffering before timing optimisation is the idea of [@karandikar07].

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
| `opt.max_fanout` | 0: none | a fallback limit and a cap on a stage |
| `opt.buffer.mode` | `threshold` | |
| `opt.buffer.topology` | `placed` | |
| `opt.buffer.builder` | `cluster` | |
| `opt.buffer.dp_sinks` | 64 | ours |
| `opt.buffer.dp_step_um` | 20 | ours |
| `opt.critical_slack` | 0 | mode `full` |
| `opt.buffer.rounds` | 4 | ours, proposed |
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

Inputs: the netlists of `cva6.default` (200k cells) and `snitch_cluster.minimal` (1M cells) from the corpus synthesis flow with sky130 hd and the constraints of the corpus, uniquified, `timing.hfn.threshold = 1000`, `opt.buffer.rounds = 4`, the clustering builder, the default trial placement (`synth.wire.*` with the per-cell work budget), a release build, one run at a time on a shared host of 16 threads, measured on the commit of the per-cell trial budget. The flow is `lib.load`, `io.read_verilog`, `io.read_sdc`, `design.uniquify`, `timing.drc` (no wires), `opt.buffer`, `timing.drc`. Each pair is the release binary of the trees alone and of the trees with the repair, run back to back. The 1-minute load average at the start of the runs was 3 to 20, so times are indicative.

| Design | Threads | Trees only (s wall / CPU) | Trees and repair (s wall / CPU) | Peak RSS, trees only / with repair (MiB) |
|---|---|---|---|---|
| cva6 | 1 | 149.2 / 148.8 | 385.4 / 334.0 | 1496 / 1098 |
| cva6 | 16 | 31.6 / 252.0 | 68.3 / 389.4 | 1576 / 1172 |
| snitch_cluster.minimal | 1 | 851.5 / 774.1 | 1196.6 / 1112.2 | 5359 / 3572 |
| snitch_cluster.minimal | 16 | 135.2 / 918.0 | 239.5 / 1412.4 | 5553 / 3680 |

A round is one timer build and update, the design-rule check, the moves and the commit. The repair adds the time of its rounds and of the final check to the flow: at one thread about 240 s on cva6 (four rounds and the final check, about 45 s each) and about 350 s on snitch_cluster.minimal (about 70 s each). The timer is rebuilt every round. The peak memory is lower than that of the trees alone because the check after the trees no longer builds a second timer next to the one of the selection. The result is the same bytes at 1, 8 and 16 threads (tests).

Violations by class after the trial placement (transition pins, capacitance nets, fanout nets), with the trial wires and without wires (`timing.drc`, `timing.wire = none`; no transition pin violates without wires):

| Design | With trial wires: before | after the trees | after the repair | Without wires: before | after the trees | after the repair |
|---|---|---|---|---|---|---|
| cva6 | 126,557 / 9,575 / 0 | 94,832 / 9,571 / 0 | 36,036 / 7,061 / 0 | 0 / 8,330 / 0 | 0 / 8,324 / 0 | 0 / 7,055 / 0 |
| snitch_cluster.minimal | 584,124 / 11,239 / 0 | 197,272 / 11,229 / 0 | 57,607 / 3,209 / 0 | 0 / 5,359 / 0 | 0 / 5,319 / 0 | 0 / 2,109 / 0 |

Both repairs end at the round limit (`OPT0009`) with moves still being made: cva6 made 1397, 584, 35 and 2 upsizes and buffered 750, 29, 4 and 0 nets (12,447, 413, 56 and 0 buffers); snitch_cluster.minimal made 5093, 2066, 55 and 1 upsizes and buffered 1886, 102, 14 and 0 nets (28,263, 1597, 979 and 0 buffers). Fanout has no limit in either library or constraint set, so its count is 0. What is left is named net by net by `OPT0006` to `OPT0008`. The notes of the trees show `OPT0018` (the modules sit far apart after the coarse trial) and `OPT0024` (fixed port boundaries over one stage, a new port is needed) on the nets involved. The nets with the largest load after the repair are driven by a buffer of the trees (`g0/X`, 10 pF against a limit of 5 pF on snitch_cluster.minimal). A net that already has a tree is not given a second one.

## Revisit when

- The dynamic program on moderate nets wins on worst slack, total negative slack and area over the clustering: `opt.buffer.builder` defaults to `vg`. A faster merge of the solution sets is needed if the work of a large `dp_sinks` is too high.
- Port punching leaves most `OPT0024` nets open on a design where the ports lead to segments that cannot move (ports on their net, cycles): a second grouping rule or a pin-level rebinding is needed.
- Buffer removal after placement undoes most of these trees: the default mode moves to `drc`.
- A library offers inverters but few buffer sizes: inverter pairs join the tree builders.
